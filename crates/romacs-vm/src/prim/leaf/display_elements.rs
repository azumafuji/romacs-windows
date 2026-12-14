//! The display elements of a window's buffer on a terminal frame, in the
//! order xdisp.c's `get_next_display_element` delivers them: at each stop
//! position the display property (`handle_display_prop`), then invisibility
//! (`handle_invisible_prop`), then overlay strings (`load_overlay_strings`),
//! then the characters, each classified as `get_next_display_element` and
//! term.c `produce_glyphs` do. The window's buffer is current throughout.
//! A `composition` property is not realized: composed text shows as its
//! characters (ledger/divergences/VM2-COMPOSITE1.md).
use super::{Fault, Leaf, Value};
use crate::coordinates::{ByteOffset, CharOffset, text_count};
use crate::data::Object;
use crate::overlay_order::{display_order, OverlayEntry};
mod glyphs;
mod spec;
mod stretch;

pub(super) type R<T> = std::result::Result<T, Fault>;

/// How the iterator delivers the element (`it->method`, and whether
/// `it->object` is the buffer).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Method { Buffer, Vector, String, Stretch }

/// How a glyphless character shows (`glyphless-char-display`): a thin
/// space, an empty box, or a box holding its code or an ACRONYM string.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Glyphless { ThinSpace, EmptyBox, HexCode, Acronym(crate::Value) }

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Shape {
    /// One character, including a tab or newline. Layout measures it.
    Glyph(u32),
    Stretch { width: i64, zero_ok: bool, rule: Option<romacs_layout_input::RuleStyle> },
    /// `:align-to', TARGET columns from the text area's left edge; RULE, either's `:rule'.
    Align { target: i64, rule: Option<romacs_layout_input::RuleStyle> },
    /// A glyphless character shown as WIDTH columns (term.c
    /// `produce_glyphless_glyph`).
    Glyphless { width: i64, c: u32, how: Glyphless },
    /// `:relative-width` FACTOR of the glyph C would make, in pixels once
    /// a host measures it (a host's elements only).
    RelativeStretch { factor: f64, c: u32 },
    /// Index into the source's images, so elements stay small.
    Image(usize),
    /// A `(tree ...)` connector's stretch WIDTH pixels wide, drawing the source's tree AT.
    Tree { width: i64, at: usize },
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Elem {
    pub shape: Shape,
    pub method: Method,
    /// `IT_CHARPOS` while the element is loaded.
    pub charpos: i64,
    /// `IT_DISPLAYING_WHITESPACE`.
    pub whitespace: bool,
    pub text_area: bool,
    /// `IT_STRING_CHARPOS`, inside a string.
    pub strpos: Option<usize>,
    pub from_display: bool,
    /// The string delivering the element, else nil.
    pub object: crate::Value,
    /// A glyph of the ellipsis that stands for invisible text, not of the
    /// character at CHARPOS (or STRPOS), with its glyph code's face, else nil.
    pub ellipsis: Option<crate::Value>,
    /// A display vector glyph's own face, merged over the text's: the
    /// `escape-glyph` of an escape or control sequence, `nobreak-space` or
    /// `nobreak-hyphen`, or a display table glyph code's face; else nil.
    pub face: Option<crate::Value>,
}

/// One delivery: the element (None at the end), and the buffer position
/// the iterator reads from before loading it, when that is the buffer
/// (`GET_FROM_BUFFER` at a character or at a stop position).
#[derive(Clone, Copy, Debug)]
pub(super) struct Slot { pub pre: Option<i64>, pub elem: Option<Elem> }

/// What a window shows of its buffer, fixed for one measurement.
pub(super) struct View {
    pub window: Value,
    pub buffer: Value,
    pub begv: i64,
    pub zv: i64,
    /// The column width in pixels, for `(N)` pixel display specs.
    pub column: i64,
    /// `window_box_width` (`TEXT_AREA`) and the margins, in pixels.
    pub box_width: i64,
    pub left_margin: i64,
    pub right_margin: i64,
    /// The x a row's line number takes (`lnum_pixel_width`), in pixels.
    pub lnum: i64,
}

/// How `nobreak-char-display` and `nobreak-char-ascii-display` combine.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NoBreak { Literal, Highlight, Ascii, Escape }

/// Buffer variables the iterator reads (`init_iterator`).
struct Look {
    ctl_arrow: bool,
    display_table: Option<Value>,
    nobreak: NoBreak,
    raw_hex: bool,
    glyphless: Value,
    unibyte_via_language: bool,
}

/// Steps of generating elements between the iterator's polls.
const POLL_STEPS: u32 = 1024;
/// A display string's bytes decoded between polls.
const DECODE_BYTES: usize = 1 << 20;

pub(super) struct Source<'l, 'a> {
    leaf: &'l mut Leaf<'a>,
    view: View,
    look: Look,
    syms: Syms,
    slots: Vec<Slot>,
    /// Next buffer position to deliver, and its byte.
    next: i64,
    byte: usize,
    /// Characters before here need no stop handling.
    run_end: i64,
    stop_due: bool,
    /// The buffer position the iterator read from before the next element.
    pre: Option<i64>,
    ended: bool,
    /// How many columns a character takes (`width_rule.rs`), read once.
    rule: crate::width_rule::WidthRule,
    images: Vec<romacs_layout_input::InlineImage>,
    trees: Vec<romacs_layout_input::TreeConnector>,
    /// Steps taken, for `poll`.
    polls: u32,
    /// Which ASCII characters show as themselves (`plain_run`), once asked.
    plain: Option<[bool; 128]>,
}

#[derive(Clone, Copy)]
struct Syms {
    display: Value, invisible: Value, before: Value, after: Value, priority: Value,
    space: Value, when: Value, disable_eval: Value, margin: Value,
    left_margin: Value, right_margin: Value, left_fringe: Value, right_fringe: Value, image: Value, surface: Value, tree: Value,
    slice: Value, space_width: Value, height: Value, raise: Value, min_width: Value, width: Value,
    relative_width: Value, align_to: Value, text: Value, left: Value, right: Value, center: Value,
    scroll_bar: Value, plus: Value, minus: Value, zero_width: Value, thin_space: Value, empty_box: Value,
    hex_code: Value, escape_glyph: Value, nobreak_space: Value, nobreak_hyphen: Value,
}

fn fault(message: &str) -> Fault { Fault::Error(message.into()) }
pub(super) fn unsupported(what: &str) -> Fault { Fault::unsupported(format_args!("window-text-pixel-size {what}")) }

/// A replacing display specification (`handle_single_display_spec`).
/// A margin's string or space shows outside the text area.
#[derive(Clone, Copy)]
enum Replacement { String(Value, bool), Space(Value, bool), Nothing, Tree(Value, bool),
    /// An image spec on a window-system frame, with the `(slice ...)` plist
    /// tail beside it (else nil).
    Image(Value, bool, Value) }

/// One character of a buffer or string, before classification.
#[derive(Clone, Copy)]
struct Origin { charpos: i64, string: Value, strpos: Option<usize>, from_display: bool, text_area: bool, whitespace_under: bool }

impl Origin {
    fn element(self, shape: Shape, method: Method) -> Elem {
        Elem {
            shape, method, charpos: self.charpos, whitespace: self.whitespace_under,
            text_area: self.text_area, strpos: self.strpos, from_display: self.from_display,
            object: self.string, ellipsis: None, face: None,
        }
    }
}

impl<'l, 'a> Source<'l, 'a> {
    pub(super) fn new(leaf: &'l mut Leaf<'a>, view: View, start: i64) -> R<Self> {
        let syms = Syms::new(leaf);
        let look = Look::new(leaf)?;
        let byte = leaf.buffer_byte(view.buffer, start)?;
        let rule = leaf.vm.width_rule().map_err(Fault::Error)?;
        Ok(Source { leaf, view, look, syms, slots: vec![], next: start, byte, run_end: start, stop_due: true,
            pre: None, ended: false, rule, images: vec![], trees: vec![], polls: 0, plain: None })
    }

    /// Between steps of generating elements, which can walk far inside one
    /// slot: a motion answers inspect requests and, if Lisp asked, quits.
    fn step(&mut self) -> R<()> {
        self.polls = self.polls.wrapping_add(1);
        if self.polls.is_multiple_of(POLL_STEPS) { self.leaf.vm.native_poll() } else { Ok(()) }
    }

    /// The buffer's characters from the next one on, before TO and the
    /// next stop, that show as themselves, one glyph each in the buffer's
    /// face: printable ASCII, TAB and newline with no display table or
    /// glyphless method for them. Taken at once, as GNU's iterator would
    /// deliver them one by one, once every element generated was asked for
    /// (DELIVERED of them): their position, byte and number. The last such
    /// character before another is left to the iterator, which reads it as
    /// the one before (a joiner's). None where fewer than two would be taken.
    pub(super) fn plain_run(&mut self, delivered: usize, to: i64) -> R<Option<(i64, usize, usize)>> {
        if delivered != self.slots.len() || self.ended || self.stop_due || self.look.display_table.is_some() { return Ok(None); }
        let limit = self.run_end.min(to) - 1;
        if limit - self.next < 2 { return Ok(None); }
        let plain = self.plain_ascii()?;
        let (start, byte) = (self.next, self.byte);
        let mut len = 0;
        let wanted = usize::try_from(limit - start).unwrap_or(0);
        while len < wanted {
            let chunk = self.text().chunk_from(byte + len);
            let taken = chunk.iter().take(wanted - len).take_while(|&&c| c < 0x80 && plain[usize::from(c)]).count();
            len += taken;
            if taken == 0 || len < wanted && taken < chunk.len() { break; }
        }
        // Stopped by another character: the one before it is the iterator's.
        if len < wanted { len = len.saturating_sub(1); }
        if len < 2 { return Ok(None); }
        (self.next, self.byte) = (start + text_count(len), byte + len);
        let before = self.polls;
        self.polls = self.polls.wrapping_add(u32::try_from(len).unwrap_or(u32::MAX));
        if before / POLL_STEPS != self.polls / POLL_STEPS { self.leaf.vm.native_poll()?; }
        Ok(Some((start, byte, len)))
    }
    /// Which ASCII characters show as themselves: printable ones, TAB and
    /// newline, but those `glyphless-char-display` gives a method.
    fn plain_ascii(&mut self) -> R<[bool; 128]> {
        if let Some(plain) = self.plain { return Ok(plain); }
        let mut plain = [false; 128];
        for c in (0x20..0x7f).chain([0x09, 0x0a]) { plain[c as usize] = self.glyphless(c)?.is_none(); }
        self.plain = Some(plain);
        Ok(plain)
    }

    pub(super) fn window(&self) -> Value { self.view.window }
    /// The leaf the elements come from, for a host layout to measure them.
    pub(super) fn leaf(&mut self) -> &mut Leaf<'a> { self.leaf }
    pub(super) fn image(&self, at: usize) -> romacs_layout_input::InlineImage {
        self.images[at]
    }

    fn text(&self) -> &crate::annotations::AnnotatedBuffer {
        match self.leaf.vm.shown_text(self.view.buffer) { Ok(b) => b, _ => unreachable!("checked text buffer") }
    }
    fn char_at(&self, byte: usize) -> u32 {
        // The text's scalar where it lies, then the raw-byte listing (empty
        // for pure Unicode text) decides its code.
        self.text().character_at(ByteOffset(byte)).ok().flatten().and_then(|code| u32::try_from(code).ok()).unwrap_or(0)
    }
    fn buffer_whitespace(&self, pos: i64) -> R<bool> {
        if pos >= self.view.zv { return Ok(false); }
        let byte = self.leaf.buffer_byte(self.view.buffer, pos)?;
        Ok(matches!(self.char_at(byte), 0x20 | 0x09))
    }
    fn property(&mut self, pos: i64, key: Value) -> R<(Value, Value)> {
        let byte = self.leaf.buffer_byte(self.view.buffer, pos)?;
        self.leaf.vm.char_property_at_byte(self.view.buffer, byte, key, Some(self.view.window)).map_err(Fault::Error)
    }

    fn emit(&mut self, elem: Elem) {
        let pre = self.pre.take();
        self.slots.push(Slot { pre, elem: Some(elem) });
    }

    /// Generate until at least one more slot exists, or the text ends.
    fn generate(&mut self) -> R<()> {
        let before = self.slots.len();
        while self.slots.len() == before && !self.ended {
            // Text can show as nothing: this may walk far inside one slot.
            self.step()?;
            if self.stop_due || self.next >= self.run_end {
                self.handle_stop()?;
                continue;
            }
            self.buffer_char()?;
        }
        Ok(())
    }

    fn buffer_char(&mut self) -> R<()> {
        let (pos, byte) = (self.next, self.byte);
        let c = self.char_at(byte);
        self.next += 1;
        self.byte += crate::lstring::char_string(c, &mut [0; 5]);
        if self.pre.is_none() { self.pre = Some(pos); }
        let origin = Origin { charpos: pos, string: Value::NIL, strpos: None, from_display: false, text_area: true,
            whitespace_under: matches!(c, 0x20 | 0x09) };
        self.character(c, origin)
    }

    fn move_to(&mut self, pos: i64) -> R<()> {
        self.next = pos;
        self.byte = self.leaf.buffer_byte(self.view.buffer, pos)?;
        Ok(())
    }

    /// `handle_stop` at the next buffer position.
    fn handle_stop(&mut self) -> R<()> {
        let p = self.next;
        self.stop_due = false;
        if self.pre.is_none() { self.pre = Some(p); }
        if p < self.view.zv {
            let (spec, overlay) = self.property(p, self.syms.display)?;
            if spec != Value::NIL && let Some(replacement) = self.display_spec(spec, false, false)? {
                let end = match self.overlay_span(overlay)? {
                    Some((_, end)) => end.clamp(self.view.begv, self.view.zv),
                    None => self.display_end(p)?,
                };
                self.overlay_strings(p, p)?;
                let origin = Origin { charpos: p, string: Value::NIL, strpos: None, from_display: true, text_area: true,
                    whitespace_under: self.buffer_whitespace(p)? };
                self.replacement(replacement, origin)?;
                self.move_to(end)?;
                self.stop_due = true;
                return Ok(());
            }
            let (property, overlay) = self.property(p, self.syms.invisible)?;
            let invisible = self.leaf.invisible_kind(property)?;
            if invisible != 0 {
                let (end, ellipsis) = self.skip_invisible(p, invisible == 2)?;
                self.move_to(end)?;
                self.stop_due = true;
                if overlay == Value::NIL && self.has_overlay_strings(p)? {
                    self.overlay_strings(p, end)?;
                }
                if ellipsis { self.ellipsis(Origin { charpos: end, string: Value::NIL, strpos: None, from_display: false,
                    text_area: true, whitespace_under: self.buffer_whitespace(end)? }); }
                return Ok(());
            }
        }
        self.overlay_strings(p, p)?;
        if p >= self.view.zv {
            self.ended = true;
            return Ok(());
        }
        let zv_byte = self.leaf.buffer_byte(self.view.buffer, self.view.zv)?;
        let boundary = self.leaf.vm.next_property_boundary(self.view.buffer, ByteOffset(self.byte), ByteOffset(zv_byte))
            .map_err(Fault::Error)?;
        self.run_end = self.text().char_of_byte(boundary).map_err(Fault::Error)?.position().max(p + 1);
        Ok(())
    }

    /// The span of OVERLAY, nil when a text property gave the value.
    fn overlay_span(&self, overlay: Value) -> R<Option<(i64, i64)>> {
        if overlay == Value::NIL { return Ok(None); }
        self.leaf.vm.overlay_positions(overlay).map_err(Fault::Error)
    }

    /// `display_prop_end` over the buffer.
    fn display_end(&mut self, p: i64) -> R<i64> {
        let (at, display, buffer) = (Value::integer(p).map_err(Fault::Error)?, self.syms.display, self.view.buffer);
        let end = self.leaf.vm.next_single_char_property_change_values(at, display, buffer, Value::NIL)?;
        Ok(end.integer_value().unwrap_or(self.view.zv))
    }

    /// `handle_invisible_prop` over buffer text from P (`Leaf::skip_hidden`):
    /// the first visible position after it, and whether any of the skipped
    /// text asks for an ellipsis.
    fn skip_invisible(&mut self, p: i64, ellipsis: bool) -> R<(i64, bool)> {
        self.leaf.skip_hidden(self.view.buffer, self.view.window, (p, self.view.zv), ellipsis)
    }

    /// Overlay boundaries at P in descending tree order: later starts first,
    /// then older insertions first for overlays sharing a start.
    fn overlays_at(&mut self, p: i64) -> R<Vec<(Value, i64, i64, u64)>> {
        let lo = self.leaf.buffer_byte(self.view.buffer, (p - 1).max(self.view.begv))?;
        let hi = self.leaf.buffer_byte(self.view.buffer, (p + 1).min(self.view.zv))?;
        let mut found = vec![];
        self.leaf.vm.visit_overlays_in(self.view.buffer, ByteOffset(lo)..ByteOffset(hi), |overlay, _| found.push(overlay))
            .map_err(Fault::Error)?;
        let mut out = vec![];
        for overlay in found {
            if !self.leaf.vm.overlay_applies_to(overlay, self.view.window) { continue; }
            if let Some((start, end)) = self.leaf.vm.overlay_positions(overlay).map_err(Fault::Error)?
                && (start == p || end == p) && !out.iter().any(|(o, _, _, _)| *o == overlay) {
                let inserted = self.leaf.vm.overlay(overlay).map_err(Fault::Error)?.inserted;
                out.push((overlay, start, end, inserted));
            }
        }
        out.sort_by_key(|&(_, start, _, inserted)| (std::cmp::Reverse(start), inserted));
        Ok(out)
    }

    /// `load_overlay_strings` at P. An overlay over invisible text shows
    /// both strings at either end.
    fn overlay_string_list(&mut self, p: i64) -> R<Vec<Value>> {
        let mut entries = vec![];
        for (overlay, start, end, _) in self.overlays_at(p)? {
            let property = self.leaf.vm.overlay_property(overlay, self.syms.invisible).map_err(Fault::Error)?;
            let invisible = self.leaf.invisible_kind(property)? != 0;
            let priority = self.leaf.vm.overlay_property(overlay, self.syms.priority).map_err(Fault::Error)?
                .integer_value().unwrap_or(0);
            for (key, after, shows) in [(self.syms.before, false, start == p || (end == p && invisible)),
                (self.syms.after, true, end == p || (start == p && invisible))] {
                let string = self.leaf.vm.overlay_property(overlay, key).map_err(Fault::Error)?;
                if shows && self.nonempty_string(string) { entries.push(OverlayEntry { overlay, string, priority, after, start }); }
            }
        }
        Ok(display_order(entries))
    }
    fn nonempty_string(&self, v: Value) -> bool {
        self.leaf.vm.str_view(v).is_some_and(|s| s.chars > 0)
    }
    fn has_overlay_strings(&mut self, p: i64) -> R<bool> { Ok(!self.overlay_string_list(p)?.is_empty()) }

    /// The overlay strings at P, delivered at buffer position CHARPOS.
    fn overlay_strings(&mut self, p: i64, charpos: i64) -> R<()> {
        let under = self.buffer_whitespace(charpos)?;
        for string in self.overlay_string_list(p)? {
            self.string(string, Origin { charpos, string, strpos: None, from_display: false, text_area: true, whitespace_under: under })?;
        }
        Ok(())
    }

    /// STRING's (byte, character) pairs and whether it is unibyte, decoded in
    /// bounded chunks with a poll between, the string borrowed only within one.
    fn string_chars(&mut self, string: Value) -> R<(Vec<(usize, u32)>, bool)> {
        let (mut at, mut out) = (0, vec![]);
        loop {
            let view = self.leaf.vm.str_view(string).ok_or_else(|| fault("display string required"))?;
            let (bytes, unibyte) = (view.bytes(), !view.is_multibyte());
            let end = bytes.len().min(at + DECODE_BYTES);
            while at < end {
                if unibyte {
                    out.push((at, unibyte_char(bytes[at])));
                    at += 1;
                } else {
                    let (c, width) = crate::lstring::string_char(&bytes[at..]);
                    out.push((at, c));
                    at += width;
                }
            }
            if at >= bytes.len() { return Ok((out, unibyte)); }
            self.leaf.vm.native_poll()?;
        }
    }

    /// A string's characters with its own invisible and, unless it came
    /// from a display property, display properties.
    fn string(&mut self, string: Value, origin: Origin) -> R<()> {
        self.leaf.vm.note_string();
        let (chars, unibyte) = self.string_chars(string)?;
        if self.look.unibyte_via_language && unibyte && chars.iter().any(|&(_, c)| c > 0x7f) {
            return Err(unsupported("of a unibyte string with `unibyte-display-via-language-environment'"));
        }
        let end_byte = self.leaf.vm.str_view(string).map_or(0, |v| v.bytes().len());
        let mut i = 0;
        while i < chars.len() {
            self.step()?;
            let here = Origin { strpos: Some(i), ..origin };
            let spec = self.leaf.vm.property_textget(string, text_count(i), self.syms.display)?;
            if spec != Value::NIL && let Some(replacement) = self.display_spec(spec, true, origin.from_display)? {
                let end = self.string_run_end(string, i, self.syms.display, spec, &chars, end_byte)?;
                let under = here.whitespace_under || matches!(chars[i].1, 0x20 | 0x09);
                self.replacement(replacement, Origin { from_display: true, whitespace_under: under, ..here })?;
                i = end.max(i + 1);
                continue;
            }
            let property = self.leaf.vm.property_textget(string, text_count(i), self.syms.invisible)?;
            let invisible = self.leaf.invisible_kind(property)?;
            let boundary = self.leaf.vm.next_property_boundary(string, ByteOffset(chars[i].0), ByteOffset(end_byte))
                .map_err(Fault::Error)?.0;
            let run = char_at_byte(&chars, boundary).max(i + 1);
            if invisible != 0 {
                let (end, ellipsis) = self.skip_invisible_string(string, run, &chars, invisible == 2)?;
                if ellipsis { self.ellipsis(Origin { strpos: Some(end.min(chars.len().saturating_sub(1))), ..origin }); }
                i = end;
                continue;
            }
            for (k, &(_, c)) in chars.iter().enumerate().take(run).skip(i) {
                self.step()?;
                self.character(c, Origin { strpos: Some(k), whitespace_under: origin.whitespace_under || matches!(c, 0x20 | 0x09), ..origin })?;
            }
            i = run;
        }
        Ok(())
    }

    /// Where STRING's run of PROP, whose value at character AT is VALUE,
    /// ends (GNU's next-single-property-change): its property boundaries
    /// walked by byte, each mapped through CHARS, (byte, char) in order,
    /// without decoding the string again.
    fn string_run_end(&mut self, string: Value, at: usize, prop: Value, value: Value, chars: &[(usize, u32)], end_byte: usize) -> R<usize> {
        let mut byte = chars[at].0;
        loop {
            self.step()?;
            let next = self.leaf.vm.next_property_boundary(string, ByteOffset(byte), ByteOffset(end_byte)).map_err(Fault::Error)?.0;
            if next >= end_byte { return Ok(chars.len()) }
            let k = char_at_byte(chars, next);
            if self.leaf.vm.property_textget(string, text_count(k), prop)? != value { return Ok(k) }
            byte = next;
        }
    }

    fn skip_invisible_string(&mut self, string: Value, mut at: usize, chars: &[(usize, u32)], mut ellipsis: bool) -> R<(usize, bool)> {
        let end_byte = self.leaf.vm.str_view(string).map_or(0, |v| v.bytes().len());
        while at < chars.len() {
            self.step()?;
            let property = self.leaf.vm.property_textget(string, text_count(at), self.syms.invisible)?;
            match self.leaf.invisible_kind(property)? {
                0 => break,
                2 => ellipsis = true,
                _ => {}
            }
            let boundary = self.leaf.vm.next_property_boundary(string, ByteOffset(chars[at].0), ByteOffset(end_byte))
                .map_err(Fault::Error)?.0;
            at = char_at_byte(chars, boundary).max(at + 1);
        }
        Ok((at, ellipsis))
    }

    /// `handle_display_spec`: the replacing specification in SPEC, if any.
    /// `IN_STRING` stops at the first one, as for a string's own property.
    /// In a string from a display property (NESTED) nothing replaces.
    fn display_spec(&mut self, spec: Value, in_string: bool, nested: bool) -> R<Option<Replacement>> {
        let s = self.syms;
        // image.el animates an image by changing its `:index' in place and
        // forcing only the buffer it names (`image-show-frame'): a window
        // showing one is not reused, another view of it included. A still
        // image's spec is not copied: its property is read by the key.
        match self.leaf.pair(spec) {
            Some((head, plist)) if head == s.image => {
                let (animate, index) = (self.leaf.intern(":animate-buffer"), self.leaf.intern(":index"));
                if self.leaf.plist_value(plist, animate) != Value::NIL || self.leaf.plist_value(plist, index) != Value::NIL { self.leaf.vm.note_unknown(); }
            }
            _ => self.leaf.vm.note_read(spec),
        }
        self.leaf.display_spec(&self.syms, spec, in_string, nested)
    }

    fn replacement(&mut self, replacement: Replacement, origin: Origin) -> R<()> {
        match replacement {
            Replacement::Nothing => Ok(()),
            Replacement::Tree(spec, text_area) => self.tree_replacement(spec, text_area, origin),
            Replacement::String(string, text_area) => {
                if self.leaf.vm.str_view(string).is_some_and(|v| v.chars == 0) { return Ok(()); }
                self.string(string, Origin { string, strpos: None, from_display: true, text_area, ..origin })
            }
            Replacement::Image(spec, text_area, slice) => {
                let image = if self.leaf.pair(spec).is_some_and(|(h, _)| h == self.syms.surface) {
                    self.leaf.surface_glyph(spec)
                } else {
                    let Some(parsed) = self.leaf.image_spec(spec)? else { return Ok(()) };
                    let window = self.view.window;
                    let face = self.leaf.vm.remapped_default_face(window).map_err(Fault::Error)?;
                    self.leaf.image_glyph(&parsed, slice, face.as_ref())?
                };
                let Some(image) = image else { return Ok(()) };
                let at = self.images.len();
                self.images.push(image);
                self.emit(Origin { text_area, ..origin }.element(Shape::Image(at), Method::Stretch));
                Ok(())
            }
            Replacement::Space(spec, text_area) => {
                let origin = Origin { text_area, ..origin };
                let shape = self.stretch_shape(spec, origin)?;
                self.emit(origin.element(shape, Method::Stretch));
                Ok(())
            }
        }
    }
}

/// The index in CHARS, (byte, char) in byte order, of the first character
/// at or after BYTE; CHARS' length past its end.
fn char_at_byte(chars: &[(usize, u32)], byte: usize) -> usize {
    chars.partition_point(|&(b, _)| b < byte)
}

/// A unibyte string's byte as `get_next_display_element` shows it: a
/// non-ASCII byte is a raw-byte character (`BYTE8_TO_CHAR`).
fn unibyte_char(b: u8) -> u32 {
    if b.is_ascii() { u32::from(b) } else { 0x3f_ff_00 + u32::from(b) }
}

impl Source<'_, '_> {
    /// The index of the accessible text's line holding POS.
    pub(super) fn line_of(&mut self, pos: i64) -> R<i64> {
        let begv = self.leaf.buffer_byte(self.view.buffer, self.view.begv)?;
        let at = self.leaf.buffer_byte(self.view.buffer, pos.clamp(self.view.begv, self.view.zv))?;
        let line = |byte| self.text().line_of_byte(crate::coordinates::ByteOffset(byte)).map_err(Fault::Error);
        Ok(text_count(line(at)? - line(begv)?))
    }
}

impl Source<'_, '_> {
    /// The index of the buffer line element INDEX shows, among the
    /// accessible text's (`display_count_lines_logically`).
    pub(super) fn line_at(&mut self, index: usize) -> R<i64> {
        let slot = self.slot(index)?;
        // Where the element shows, past text the row start skips.
        let pos = slot.elem.map(|e| e.charpos).or(slot.pre).unwrap_or(self.view.zv);
        self.line_of(pos)
    }
    /// Element INDEX, generating up to it (None past the end).
    pub(super) fn slot(&mut self, index: usize) -> R<Slot> {
        while self.slots.len() <= index && !self.ended { self.generate()?; }
        Ok(self.slots.get(index).copied().unwrap_or(Slot { pre: Some(self.next), elem: None }))
    }
}

impl Look {
    fn new(leaf: &mut Leaf<'_>) -> R<Self> {
        let var = |leaf: &mut Leaf<'_>, name: &str| -> R<Value> {
            let symbol = leaf.intern(name);
            Ok(leaf.variable_value(symbol)?.unwrap_or(Value::NIL))
        };
        Ok(Look {
            ctl_arrow: var(leaf, "ctl-arrow")? != Value::NIL,
            display_table: leaf.display_table()?,
            nobreak: match (var(leaf, "nobreak-char-display")?, var(leaf, "nobreak-char-ascii-display")?) {
                (Value::NIL, _) => NoBreak::Literal,
                (Value::TRUE, Value::NIL) => NoBreak::Highlight,
                (Value::TRUE, _) => NoBreak::Ascii,
                _ => NoBreak::Escape,
            },
            raw_hex: var(leaf, "display-raw-bytes-as-hex")? != Value::NIL,
            glyphless: var(leaf, "glyphless-char-display")?,
            unibyte_via_language: var(leaf, "unibyte-display-via-language-environment")? != Value::NIL,
        })
    }
}

impl Syms {
    fn new(leaf: &mut Leaf<'_>) -> Self {
        let mut i = |name: &str| leaf.intern(name);
        Syms {
            display: i("display"), invisible: i("invisible"), before: i("before-string"),
            after: i("after-string"), priority: i("priority"),
            space: i("space"), when: i("when"), disable_eval: i("disable-eval"), margin: i("margin"), left_margin: i("left-margin"),
            right_margin: i("right-margin"), left_fringe: i("left-fringe"), right_fringe: i("right-fringe"), image: i("image"), surface: i("surface"), tree: i("tree"),
            slice: i("slice"), space_width: i("space-width"), height: i("height"), raise: i("raise"), min_width: i("min-width"),
            width: i(":width"), relative_width: i(":relative-width"), align_to: i(":align-to"), text: i("text"), left: i("left"),
            right: i("right"), center: i("center"), scroll_bar: i("scroll-bar"), plus: i("+"), minus: i("-"),
            zero_width: i("zero-width"), thin_space: i("thin-space"), empty_box: i("empty-box"), hex_code: i("hex-code"), escape_glyph: i("escape-glyph"), nobreak_space: i("nobreak-space"), nobreak_hyphen: i("nobreak-hyphen"),
        }
    }
}

impl Leaf<'_> {
    /// The byte of character position POS (1-based) in text buffer BUFFER.
    pub(super) fn buffer_byte(&self, buffer: Value, pos: i64) -> R<usize> {
        let Ok(b) = self.vm.shown_text(buffer) else { return Err(fault("text buffer required")) };
        Ok(b.byte_of_char(CharOffset::from_position(pos).unwrap_or_default()).map_err(Fault::Error)?.0)
    }
}
