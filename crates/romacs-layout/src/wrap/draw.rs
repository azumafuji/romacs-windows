//! Draw the measured characters of a row and settle its baseline.
use super::{Character, Edges, Fill, Ink, LineText, Op, Shown, Walk, px};
use crate::faces::Bound;
use crate::{Glyphs, edges, relief_strips};
use romacs_layout_input::InlineImage;
use std::rc::Rc;

/// One-pixel sides of a missing image or glyphless character's box.
fn outline(ops: &mut Vec<Op>, (x, y, w, h): (f32, f32, f32, f32), slot: u16, ink: Ink) {
    for rect in [(x, y, w, 1.0), (x, y + h - 1.0, w, 1.0), (x, y, 1.0, h), (x + w - 1.0, y, 1.0, h)] {
        ops.push(Op::solid(rect, Fill::Foreground(slot), ink, Edges::Both));
    }
}

impl Character {
    /// A positive box side before the text is a separate spacer. A
    /// nonpositive one belongs to the first glyph itself.
    fn edges(&self, first: bool, last: bool) -> Edges {
        if self.step.boxed { edges(first && self.step.side == 0.0 && self.opening, last && self.step.ends) }
        else { Edges::Both }
    }
}

impl Walk<'_> {
    /// Draw a continuation or truncation mark in the default face.
    pub(super) fn mark(&mut self, x: f32, ops: Option<&mut Vec<Op>>) {
        if self.context.glyphs_mark && let Some(ops) = ops {
            let (ascent, height, ..) = self.line.faces[0].metrics;
            let ch = self.context.special;
            ops.push(Op::Char { ch, x, y: 0.0, dy: 0.0, width: self.advance(0, ch), height, ascent,
                                ink: Ink::Face(0), edges: Edges::Both, byte: None });
        }
    }

    /// The width the cursor takes on this character. OPS is present
    /// only when the character is in view and the caller wants its ink.
    pub(super) fn draw(&mut self, item: &Character, x: f32, width: f32, byte: Option<u32>,
                       mut ops: Option<&mut Vec<Op>>, images: &mut Vec<(usize, f32)>) -> f32 {
        let (slot, height, lead) = (item.slot, item.height, item.step.lead);
        let (fill, ink) = (Fill::Background(slot), Ink::Face(slot));
        if lead > 0.0 && matches!(item.shown, Shown::Glyphs(_) | Shown::Composed { .. })
            && let Some(ops) = ops.as_deref_mut()
        {
            ops.push(Op::solid((x, 0.0, lead, height), fill, ink, Edges::Left));
        }
        match &item.shown {
            Shown::Tab | Shown::Stretch(_) => {
                let tab = matches!(item.shown, Shown::Tab);
                if (tab || width > 0.0) && let Some(ops) = ops {
                    let stretch = if tab { None } else { self.line.stretch_at(item.byte) };
                    let tree = stretch.and_then(|s| s.tree).map(|tree| Box::new(crate::tree::connector(&tree)));
                    let rule = stretch.and_then(|s| s.rule).map(crate::tree::rule);
                    let edges = if item.step.boxed { edges(item.opening, item.step.ends) } else { Edges::Both };
                    ops.push(Op::Stretch { x, y: 0.0, dy: 0.0, width, height, fill, ink, edges, tree, rule });
                }
                // GNU's x-stretch-cursor nil limits this to a column.
                let cell = self.line.faces[0].metrics.2;
                if tab { width.min(cell) } else { width.clamp(0.0, cell) }
            }
            Shown::Image(image) => {
                if let Some(ops) = ops { self.image(image, item, x, width, ops, images); }
                width
            }
            Shown::Glyphs(glyphs) => self.draw_glyphs(item, glyphs, x + lead, byte, ops) + lead,
            Shown::Composed { end, advance } => {
                if let Some(ops) = ops {
                    ops.push(Op::Composed { text: self.line.text[item.byte..*end].into(), ch: item.ch, x: x + lead, dy: 0.0,
                        width: *advance + item.step.trail, height, ascent: item.ascent, slot, edges: item.edges(true, true), byte });
                }
                *advance + lead
            }
            Shown::Inside => 0.0,
        }
    }

    /// An escape can span several glyphs. The last one's cell includes
    /// the trailing box side. The first one's width sizes the cursor.
    fn draw_glyphs(&mut self, item: &Character, glyphs: &Glyphs, mut x: f32, byte: Option<u32>, mut ops: Option<&mut Vec<Op>>) -> f32 {
        let (slot, height, ascent) = (item.slot, item.height, item.ascent);
        let mut first = None;
        for (n, ch) in glyphs.chars().enumerate() {
            let last = n + 1 == glyphs.len;
            let (own, boxed) = self.glyph_of(slot, ch);
            let width = own + if last { item.step.trail } else { 0.0 };
            if x - self.context.shift < self.context.width && let Some(ops) = ops.as_deref_mut() {
                let edges = item.edges(n == 0, last);
                if let Some(glyph) = boxed {
                    let trail = if item.step.boxed { width - px::signed(i64::from(glyph.width)) } else { 0.0 };
                    self.glyphless(ops, item, &glyph, (x, trail), edges, byte);
                } else {
                    ops.push(Op::Char { ch, x, y: 0.0, dy: 0.0, width, height, ascent, ink: Ink::Face(slot), edges, byte });
                }
            }
            first.get_or_insert(width);
            x += width;
        }
        first.unwrap_or(item.cell)
    }

    /// The advance of C, a glyph of GLYPHS drawn in SLOT's face, and its
    /// box when no font has it. An escape's glyphs are ASCII.
    fn glyph_of(&mut self, slot: u16, c: char) -> (f32, Option<Rc<crate::glyphless::Glyph>>) {
        let real = &self.line.faces[slot as usize];
        if c.is_ascii() { return (real.advance(c, self.faces, &mut self.fonts), None); }
        let cell = real.metrics.2;
        match real.bound(c, self.faces, &mut self.fonts) {
            _ if crate::is_icon(c) => (cell, real.boxed_char(c, self.faces, &mut self.fonts)),
            // A cell is its columns in a batch session's cells.
            Bound::Cell => (real.advance(c, self.faces, &mut self.fonts), None),
            Bound::Font(glyph, _) => (glyph.advance_px, None),
            Bound::Glyphless(glyph, _, boxed) => (glyph.advance_px, Some(boxed)),
        }
    }

    /// IMAGE's slot at X: the slot in the face's background, the
    /// image, a surface, or a failed image's outline in it, and its
    /// relief; each on the image's own ascent (IMAGES).
    fn image(&self, image: &InlineImage, item: &Character, x: f32, width: f32, ops: &mut Vec<Op>, images: &mut Vec<(usize, f32)>) {
        let (slot, height) = (item.slot, item.height);
        let slot_at = ops.len();
        let face = Ink::Face(slot);
        ops.push(Op::solid((x, 0.0, width, height), Fill::Background(slot), face, Edges::Both));
        // The body: where the image, a surface, or a failed image's outline goes.
        let (_, _, sw, sh) = image.source;
        let (bx, by, bw, bh) = (x + px::signed(image.body_x), px::signed(image.body_y), px::signed(sw), px::signed(sh));
        if image.image != 0 {
            let (sx, sy, _, _) = image.source;
            let (fw, fh) = (px::signed(image.full.0.max(1)), px::signed(image.full.1.max(1)));
            ops.push(Op::Image { image: image.image, x: bx, y: by, dy: 0.0, width: bw, height: bh,
                source: [px::signed(sx) / fw, px::signed(sy) / fh, px::signed(sw) / fw, px::signed(sh) / fh], slot: [x, 0.0, width, height], face: slot });
        } else if image.surface != 0 {
            // A native surface (a model) composited in the slot.
            ops.push(Op::Surface { surface: (image.surface, image.presentation), x: bx, y: by, dy: 0.0, width: bw, height: bh, face: slot });
        } else {
            outline(ops, (bx, by, bw, bh), slot, face);
        }
        let base = image.relief_background.unwrap_or_else(|| self.line.faces[slot as usize].background_pixel());
        for (sx, sy, sw, sh, pixel) in relief_strips(image, x, 0.0, base) {
            ops.push(Op::solid((sx, sy, sw, sh), Fill::Pixel(pixel), face, Edges::Both));
        }
        // Slot, body, outline and relief settle together.
        images.extend((slot_at..ops.len()).map(|at| (at, item.ascent)));
    }

    /// GLYPH, a character's of SLOT's face no font has, at X on a row
    /// HEIGHT tall with its baseline ASCENT below its top: the face's
    /// background, the box in its foreground, and inside it the box's
    /// text in the digit face. The background, TRAIL wider for the side
    /// of a box run it ends, is the glyph's cell in that run.
    fn glyphless(&mut self, ops: &mut Vec<Op>, item: &Character, glyph: &crate::glyphless::Glyph,
                 (x, trail): (f32, f32), edges: Edges, byte: Option<u32>) {
        let (slot, ascent, height) = (item.slot, item.ascent, item.height);
        let width = px::signed(i64::from(glyph.width));
        ops.push(Op::solid((x, 0.0, width + trail, height), Fill::Background(slot), Ink::Face(slot), edges));
        // The text's cells stay inside the bars, which their backgrounds
        // would otherwise cover.
        let (top, inside) = if glyph.boxed { (1.0, (height - 2.0).max(0.0)) } else { (0.0, height) };
        if glyph.boxed && width >= 1.0 && height >= 1.0 {
            outline(ops, (x, 0.0, width, height), slot, Ink::Line(slot));
        }
        let Some(digits) = self.line.faces[slot as usize].digits(self.faces, &mut self.fonts) else { return };
        for half in &glyph.halves {
            let mut at = x + px::signed(i64::from(half.x));
            for c in half.text.chars() {
                let advance = digits.advance(c, self.faces, &mut self.fonts);
                ops.push(Op::Char { ch: c, x: at, y: top, dy: 0.0, width: advance, height: inside, ascent: ascent + px::signed(i64::from(half.y)) - top, ink: Ink::Digits(slot), edges: Edges::Both, byte });
                at += advance;
            }
        }
    }
}

/// Settle the row of OPS, HEIGHT tall, on one baseline, as
/// `produce_glyphs`'s row ascent is the largest of its glyphs' (a boxed
/// glyph's grown by its box's top): each character and each stretch
/// shorter than the row moves down by that ascent less its own (the
/// ascent its face gives a stretch; IMAGES' for an image's slot and what
/// is in it, in glyph order): the row's new height and its ascent.
pub(super) fn settle(ops: &mut [Op], height: f32, images: &[(usize, f32)], line: &LineText) -> (f32, f32) {
    let ascent_of = |at: usize, op: &Op| match images.binary_search_by_key(&at, |&(i, _)| i) {
        Ok(k) => Some(images[k].1),
        Err(_) => match op {
            Op::Char { ascent, .. } | Op::Composed { ascent, .. } => Some(*ascent),
            Op::Stretch { height: h, ink: Ink::Face(slot), tree: None, .. } if *h < height => Some(line.faces[*slot as usize].metrics.0),
            _ => None,
        },
    };
    let row_ascent = ops.iter().enumerate().filter_map(|(k, op)| ascent_of(k, op)).fold(0.0f32, f32::max);
    let mut bottom = height;
    for (k, op) in ops.iter_mut().enumerate() {
        let Some(own) = ascent_of(k, op) else { continue };
        let shift = row_ascent - own;
        match op {
            Op::Char { y, dy, height: h, .. } | Op::Stretch { y, dy, height: h, .. } | Op::Surface { y, dy, height: h, .. } => {
                *dy += shift;
                bottom = bottom.max(*y + *dy + *h);
            }
            Op::Composed { dy, height: h, .. } => {
                *dy += shift;
                bottom = bottom.max(*dy + *h);
            }
            Op::Image { dy, slot, .. } => {
                *dy += shift;
                bottom = bottom.max(slot[1] + *dy + slot[3]);
            }
        }
    }
    (bottom, row_ascent)
}
