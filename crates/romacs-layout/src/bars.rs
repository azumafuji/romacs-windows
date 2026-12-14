//! The frame's bars painted over its windows: the tab bar across its top,
//! and the marked bands (`Marked`) the pane headers' painter
//! (`pane_headers.rs`) is made of.
use crate::{Backend, LayoutEngine, Store, color, contrast, edges, face_at, faces, advance, is_icon, panes, set_glyph_box_edges, validate_runs, whole};
use crate::glyphless::Glyphless;
use romacs_display_protocol::{frame_glyphs::{GlyphRowRole, StretchLook}, DisplayWindowId, FaceId, FrameGlyphBuffer, FrameGlyphBuilder, Rect};
use romacs_font::FontResolver;
use romacs_layout_input::{BandMarks, Columns, MeasureInput, NoFont, BAND_ACCENT, HeaderShape, TabBarSnapshot, TextSlice, FrameSnapshot, Face};

/// SNAPSHOT's tab bar, pane headers and panes over its windows in FRAME.
#[expect(clippy::cast_precision_loss, reason = "frame width in pixels fits in f32 mantissa")]
pub(crate) fn paint_bars(frame: &mut FrameGlyphBuffer, snapshot: &FrameSnapshot, store: &mut Store, next_face: u32) -> Result<(), String> {
    let frame = &mut FrameGlyphBuilder::new(frame);
    if snapshot.tab_bar.is_some() || snapshot.pane_headers.is_some() {
        frame.rows.begin_bars();
        if let Some(tab_bar) = &snapshot.tab_bar { paint_tab_bar(frame, tab_bar, snapshot.width as f32, store.resolver()?, &snapshot.no_font, next_face)?; }
        if let Some(headers) = &snapshot.pane_headers { crate::pane_headers::paint_pane_headers(frame, headers, store)?; }
    }
    frame.panes = panes(snapshot);
    Ok(())
}

/// Clone only the faces and per-character font bindings actually referenced by
/// BAND into FRAME at `face_base + offset + index` on BACKGROUND.
pub(crate) fn clone_band_faces(
    frame: &mut FrameGlyphBuffer, band: &TextSlice, default: usize, (face_base, offset): (u32, u32), background: romacs_display_protocol::Color,
) -> Result<(), String> {
    let mut used: Vec<usize> = Vec::with_capacity(band.face_runs.len() + 1);
    used.push(default);
    used.extend(band.face_runs.iter().map(|run| run.face.0 as usize));
    used.sort_unstable();
    used.dedup();
    let target_base = face_base.checked_add(offset).ok_or("too many faces")?;
    for index in used {
        let idx = u32::try_from(index).map_err(|e| e.to_string())?;
        let source = FaceId::new(face_base.checked_add(idx).ok_or("too many faces")?);
        let target = FaceId::new(target_base.checked_add(idx).ok_or("too many faces")?);
        let Some(copied) = frame.faces.get(&source) else { continue };
        let mut copied = copied.clone();
        (copied.id, copied.background) = (target, background);
        frame.faces.insert(target, copied);
    }
    let default_u32 = u32::try_from(default).map_err(|e| e.to_string())?;
    let mut run = 0usize;
    for (byte, ch) in band.utf8.char_indices() {
        while band.face_runs.get(run).is_some_and(|r| r.bytes.end <= byte) { run += 1; }
        let index = band.face_runs.get(run).filter(|r| r.bytes.contains(&byte)).map_or(default_u32, |r| r.face.0);
        let source = FaceId::new(face_base + index);
        if let Some(&binding) = frame.char_fonts.get(&source).and_then(|chars| chars.get(&ch)) {
            let target = FaceId::new(target_base + index);
            frame.char_fonts.entry(target).or_default().insert(ch, binding);
        }
    }
    Ok(())
}

/// Advance `max_face` past every band face id present in FRAME for BAND at `base + offset`.
pub(crate) fn advance_band_face_max(frame: &FrameGlyphBuffer, base: u32, offset: u32, band: &TextSlice, default: usize, max_face: &mut u32) {
    let target_base = base.saturating_add(offset);
    let default_idx = u32::try_from(default).unwrap_or(u32::MAX);
    for index in std::iter::once(default_idx).chain(band.face_runs.iter().map(|run| run.face.0)) {
        let id = FaceId::new(target_base.saturating_add(index));
        if frame.faces.contains_key(&id) { *max_face = (*max_face).max(id.get() + 1); }
    }
}

/// The frame's tab bar row across its top (xdisp.c display_tab_bar): FACE's
/// background, then each character in its face, in faces published above
/// the windows'. A click finds its character by these glyphs, which are
/// the tab bar's only ones and in its text's order.
fn paint_tab_bar(frame: &mut FrameGlyphBuilder<'_>, tab_bar: &TabBarSnapshot, width: f32, resolver: &mut FontResolver, no_font: &NoFont, face_base: u32) -> Result<(), String> {
    let text = &tab_bar.text;
    validate_runs(text, tab_bar.faces.len())?;
    let face = tab_bar.face.0 as usize;
    if face >= tab_bar.faces.len() || text.utf8.chars().any(char::is_control) { return Err("invalid tab bar".into()); }
    let face_text = whole::face_text(tab_bar.faces.len(), &[(text, face)]);
    let (metrics, glyphless) = whole::realize_faces(&tab_bar.faces, &face_text, |index| index == face, frame, resolver, face_base, Default::default(), no_font)?;
    let bounds = Rect::new(0.0, 0.0, width, tab_bar.height as f32);
    frame.add_background(bounds.x, bounds.y, bounds.width, bounds.height, color(tab_bar.faces[face].background));
    frame.set_draw_context(DisplayWindowId::new(0), GlyphRowRole::TabBar, Some(bounds));
    let boxed = |index: usize| tab_bar.faces[index].decor.boxed.is_some();
    let (mut x, mut box_open, mut run) = (0.0, false, 0usize);
    for (byte, ch) in text.utf8.char_indices() {
        while text.face_runs.get(run).is_some_and(|r| r.bytes.end <= byte) { run += 1; }
        let index = text.face_runs.get(run).filter(|r| r.bytes.contains(&byte)).map_or(face, |r| r.face.0 as usize);
        let id = FaceId::new(face_base + index as u32);
        let (ascent, height, cell, _) = metrics[index];
        let advance = advance(frame, id, ch, cell);
        let background = color(tab_bar.faces[index].background);
        if index != face { frame.add_background(x, 0.0, advance, bounds.height, background); }
        // Boxed characters side by side are one box run (IT_APPLY_FACE_BOX).
        let next = byte + ch.len_utf8();
        let ends = next >= text.utf8.len() || !boxed(face_at(text, next, face));
        let box_edges = if boxed(index) { edges(!box_open, ends) } else { romacs_display_protocol::BoxVerticalEdges::Both };
        match glyphless.get(index, ch) {
            Some(shown) => {
                let cell = glyphless.paint(frame, index, shown, x, 0.0, (ascent, height), id, true, 0.0);
                // Its blank character is there for a click, no cell of a run.
                if boxed(index) {
                    set_glyph_box_edges(frame, cell + 1, edges(false, false));
                    set_glyph_box_edges(frame, cell, box_edges);
                }
            }
            None => frame.add_char(ch, (x, 0.0, frame.slot_row(0.0)), (advance, height, ascent), id, box_edges),
        }
        box_open = boxed(index) && !ends;
        x += advance;
    }
    Ok(())
}

/// The tab bar's characters as FRAME paints them: each one's left edge
/// and width, in its text's order. Only the bars are read, not every
/// glyph of the frame's windows.
pub fn tab_bar_extents(frame: &FrameGlyphBuffer) -> Vec<(f32, f32)> {
    frame.rows.bar_rows().iter().flat_map(romacs_display_protocol::FrameRow::glyphs).filter_map(|glyph| match glyph {
        romacs_display_protocol::FrameGlyph::Char { row_role: GlyphRowRole::TabBar, x, width, .. } => Some((x, width)),
        _ => None,
    }).collect()
}

/// A band whose painter reads its marks (`BandMarks`): a pane header. Its
/// text starts right of the accent block, drawn in ACCENT when it has one.
pub(crate) struct Marked<'a> {
    pub(crate) text: &'a TextSlice,
    pub(crate) faces: &'a [Face],
    pub(crate) face: usize,
    pub(crate) marks: &'a romacs_layout_input::BandMarks,
    pub(crate) bounds: Rect,
    pub(crate) accent: Option<[u8; 3]>,
    /// How it is drawn: how far the box its row of text is centred in,
    /// and its pills fill, stays from its top and bottom
    /// (`HeaderShape::insets`), its room at either end, its ground.
    pub(crate) shape: HeaderShape,
}

impl Marked<'_> {
    /// The box its row of text is centred in, and its pills fill: its
    /// bounds less its insets.
    pub(crate) fn text_box(&self) -> Rect {
        let (above, below) = self.shape.insets();
        let b = self.bounds;
        Rect::new(b.x, b.y + above, b.width, (b.height - above - below).max(0.0))
    }

    /// How far below its top a row LINE pixels tall starts, centred in its
    /// text box, on a whole pixel.
    pub(crate) fn text_top(&self, line: f32) -> f32 {
        let text_box = self.text_box();
        (text_box.y - self.bounds.y + ((text_box.height - line) / 2.0).max(0.0)).floor()
    }
}

/// BAND's ground: its face's background, its overline, its accent block.
pub(crate) fn paint_ground(frame: &mut FrameGlyphBuilder<'_>, band: &Marked) {
    let (bounds, face) = (band.bounds, &band.faces[band.face]);
    frame.add_background(bounds.x, bounds.y, bounds.width, bounds.height, color(face.background));
    if let Some(line) = face.decor.overline {
        frame.add_background(bounds.x, bounds.y, bounds.width, 1.0, color(line.color.unwrap_or(face.foreground)));
    }
    if let Some(accent) = band.accent { frame.add_background(bounds.x, bounds.y, BAND_ACCENT, bounds.height, color(accent)); }
}

/// Collect BAND's characters `(byte, shown, face_index)` and advances; true
/// when any character has no font.
pub(crate) fn band_chars(band: &Marked, realized: &[std::rc::Rc<faces::Realized>], chars: &mut Vec<(usize, char, usize)>,
              advances: &mut Vec<f32>, faces: &mut faces::Faces, fonts: &mut faces::Fonts<'_>) -> bool {
    let (text, face) = (band.text, band.face);
    let (mut icons, mut run, mut has_glyphless) = (band.marks.icons.iter().peekable(), 0usize, false);
    for (byte, ch) in text.utf8.char_indices() {
        while icons.peek().is_some_and(|(at, _)| *at < byte) { icons.next(); }
        let shown = icons.peek().filter(|(at, _)| *at == byte).map_or(ch, |&&(_, icon)| icon);
        while text.face_runs.get(run).is_some_and(|r| r.bytes.end <= byte) { run += 1; }
        let index = text.face_runs.get(run).filter(|r| r.bytes.contains(&byte)).map_or(face, |r| r.face.0 as usize);
        let real = &realized[index];
        let adv = if shown.is_ascii() && !real.binds_ascii() { real.metrics.2 } else {
            match real.bound(shown, faces, fonts) {
                faces::Bound::Cell => real.metrics.2,
                faces::Bound::Font(g, _) => if is_icon(shown) { real.metrics.2 } else { g.advance_px },
                faces::Bound::Glyphless(g, ..) => { has_glyphless = true; if is_icon(shown) { real.metrics.2 } else { g.advance_px } }
            }
        };
        chars.push((byte, shown, index));
        advances.push(adv);
    }
    has_glyphless
}

impl LayoutEngine {
    /// The advance of each of INPUT's characters as a pane header's painter
    /// lays them out (`band_chars`): each character on its own, never a
    /// cluster composed as a window's text composes one (`measure`), one
    /// no face run covers in INPUT's first face, its faces realised after
    /// that face as the painter's after its palette's first; in cells, as
    /// `measure` answers. What a click on a band places by.
    ///
    /// # Errors
    ///
    /// Returns an error for faces INPUT's runs do not index, or when a font
    /// fails to resolve.
    #[expect(clippy::cast_precision_loss, reason = "a cell is far under 2^24 px wide")]
    pub fn measure_band(&mut self, input: &MeasureInput, columns: &dyn Columns) -> Result<Vec<f32>, String> {
        if input.faces.is_empty() { return Err("missing face".into()); }
        validate_runs(&input.text, input.faces.len())?;
        if matches!(self.store.backend, Backend::Cells { .. }) { return Ok(self.measure(input, columns)?.glyphs.iter().map(|g| g.0 as f32).collect()); }
        self.store.rules(input.font_selection, &input.font_alternatives, &input.fontsets, &input.no_font);
        let Store { backend: Backend::Fonts(resolver), faces: cache, .. } = &mut self.store else { return Err("a layout in character cells has no fonts".into()) };
        let mut fonts = faces::Fonts::Resolver(resolver);
        let realized = input.faces.iter().map(|f| cache.realize(f, input.faces.first(), &mut fonts)).collect::<Result<Vec<_>, _>>()?;
        let marks = BandMarks::default();
        let band = Marked { text: &input.text, faces: &input.faces, face: 0, marks: &marks, bounds: Rect::default(), accent: None, shape: HeaderShape::Float };
        let (mut chars, mut advances) = (vec![], vec![]);
        band_chars(&band, &realized, &mut chars, &mut advances, cache, &mut fonts);
        Ok(advances)
    }
}

/// Paint pill fills in the band's text box (`Marked::insets`), fill
/// `char_pill` slots, and return distinct `(face_index, pill_foreground)` keys.
pub(crate) fn band_pills(frame: &mut FrameGlyphBuffer, band: &Marked, chars: &[(usize, char, usize)],
              places: &[Option<(f32, f32)>], char_pill: &mut [Option<usize>]) -> Vec<(usize, [u8; 3])> {
    let (mut pill_keys, bounds) = (vec![], band.text_box());
    for segment in &band.marks.segments {
        let Some(pill) = segment.pill else { continue };
        let first = chars.partition_point(|c| c.0 < segment.bytes.start);
        let end = chars.partition_point(|c| c.0 < segment.bytes.end);
        let mut visible = places[first..end].iter().copied().flatten();
        let Some((start, first_w)) = visible.next() else { continue };
        let (last, width) = visible.last().unwrap_or((start, first_w));
        frame.rounded_fills.push(romacs_display_protocol::RoundedFill {
            bounds: Rect::new(bounds.x + start, bounds.y, last + width - start, bounds.height),
            radius: pill.radius as f32, color: color(pill.background), border: pill.border.map(color),
            opaque: band.shape == HeaderShape::Float,
        });
        let Some(foreground) = pill.foreground else { continue };
        for (i, &(_, ch, index)) in chars[first..end].iter().enumerate() {
            let own = band.faces[index].foreground;
            if is_icon(ch) && own != band.faces[band.face].foreground && contrast(own, pill.background) >= 3.0 { continue; }
            let key = (index, foreground);
            let slot = pill_keys.iter().position(|k| *k == key).unwrap_or_else(|| { pill_keys.push(key); pill_keys.len() - 1 });
            char_pill[first + i] = Some(slot);
        }
    }
    pill_keys
}

/// Publish a band's base faces, any glyphless faces, and pill-recoloured copies.
pub(crate) fn publish_band_faces(frame: &mut FrameGlyphBuffer, realized: &[std::rc::Rc<faces::Realized>], chars: &[(usize, char, usize)],
                      pill_keys: &[(usize, [u8; 3])], pills: &mut Vec<(usize, [u8; 3], FaceId)>, has_glyphless: bool,
                      (faces, fonts): (&mut faces::Faces, &mut faces::Fonts<'_>)) -> Result<(u32, Glyphless), String> {
    let face_base = frame.faces.keys().map(|id| id.get() + 1).max().unwrap_or(0);
    let len = u32::try_from(realized.len()).map_err(|e| e.to_string())?;
    let id_of = |i: usize| FaceId::new(face_base + u32::try_from(i).unwrap_or(0));
    for (index, real) in realized.iter().enumerate() { real.publish(frame, id_of(index), Default::default()); }
    let mut glyphless = Glyphless::default();
    if has_glyphless {
        let derived = len.checked_mul(3).and_then(|n| n.checked_add(face_base)).ok_or("too many faces")?;
        glyphless.end = len.checked_mul(4).and_then(|n| n.checked_add(derived)).ok_or("too many faces")?;
        for (index, real) in realized.iter().enumerate() {
            let mut unresolved: Vec<char> = chars.iter().filter(|&&(_, ch, idx)| idx == index && (!ch.is_ascii() || real.binds_ascii()))
                .map(|&(_, ch, _)| ch).filter(|&ch| matches!(real.bound(ch, faces, fonts), faces::Bound::Glyphless(..))).collect();
            unresolved.sort_unstable();
            unresolved.dedup();
            if !unresolved.is_empty() {
                faces::bind_glyphless(real, (index, id_of(index)), (derived, realized.len()), &unresolved, (frame, &mut glyphless), faces, fonts)?;
            }
        }
    }
    let mut next = face_base.saturating_add(len).max(glyphless.end);
    pills.reserve(pill_keys.len());
    for &(index, foreground) in pill_keys {
        let Some(mut copied) = frame.faces.get(&id_of(index)).cloned() else { continue };
        let id = FaceId::new(next);
        next += 1;
        (copied.id, copied.foreground) = (id, color(foreground));
        frame.faces.insert(id, copied);
        pills.push((index, foreground, id));
    }
    Ok((face_base, glyphless))
}

/// Bind non-ASCII, icon and per-glyph chars into their final faces.
pub(crate) fn bind_band_chars(frame: &mut FrameGlyphBuffer, base: u32, pills: &[(usize, [u8; 3], FaceId)], realized: &[std::rc::Rc<faces::Realized>],
                   chars: &[(usize, char, usize)], char_pill: &[Option<usize>], (faces, fonts): (&mut faces::Faces, &mut faces::Fonts<'_>)) {
    let id_of = |i: usize| FaceId::new(base + u32::try_from(i).unwrap_or(0));
    for (i, &(_, shown, index)) in chars.iter().enumerate() {
        let real = &realized[index];
        if shown.is_ascii() && !real.binds_ascii() { continue; }
        let id = char_pill[i].map_or_else(|| id_of(index), |s| pills[s].2);
        real.bind(frame, id, shown, faces, fonts);
    }
}

/// One item queued for emission in a boxed pane header band so box-run edges
/// are computed once and passed directly to `add_stretch` / `add_char`.
enum BandItem {
    Fill { left: f32, width: f32, run_slot: usize },
    Char { shown: char, index: usize, left: f32, y: f32, width: f32, height: f32, ascent: f32, id: FaceId, run_slot: Option<usize> },
}

/// Compute `BoxVerticalEdges` for each entry in RUN (each `(left, width, box_line)`).
fn band_run_edges(run: &[(f32, f32, Option<romacs_layout_input::BoxLine>)]) -> Vec<romacs_display_protocol::BoxVerticalEdges> {
    let joins = |a: Option<&(f32, f32, Option<romacs_layout_input::BoxLine>)>, b: &(f32, f32, Option<romacs_layout_input::BoxLine>)|
        a.is_some_and(|a| a.2 == b.2 && (a.0 + a.1 - b.0).abs() < 0.01);
    (0..run.len()).map(|k| {
        if run[k].2.is_none() { return romacs_display_protocol::BoxVerticalEdges::Both; }
        let open_left = joins(k.checked_sub(1).and_then(|p| run.get(p)), &run[k]);
        let open_right = run.get(k + 1).is_some_and(|next| joins(Some(&run[k]), next));
        edges(!open_left, !open_right)
    }).collect()
}

/// Emit ITEMS into FRAME with precomputed box-run EDGES.
fn emit_band_items(
    frame: &mut FrameGlyphBuilder<'_>, items: Vec<BandItem>, run: &[(f32, f32, Option<romacs_layout_input::BoxLine>)],
    run_edges: &[romacs_display_protocol::BoxVerticalEdges],
    (bounds, background, band_id, row, boxes, glyphless): (Rect, [u8; 3], FaceId, u32, bool, &Glyphless),
) {
    for item in items {
        match item {
            BandItem::Fill { left, width, run_slot } => {
                let look = StretchLook { edges: run_edges[run_slot], ..StretchLook::default() };
                frame.add_stretch((left, bounds.y, row), (width, bounds.height), color(background), band_id, look);
            }
            BandItem::Char { shown, index, left, y, width, height, ascent, id, run_slot } => {
                let box_edges = run_slot.map_or(romacs_display_protocol::BoxVerticalEdges::Both, |slot| run_edges[slot]);
                match glyphless.get(index, shown) {
                    Some(glyph) => {
                        let at = glyphless.paint(frame, index, glyph, left, y, (ascent, height), id, true, 0.0);
                        if boxes && matches!(frame.rows.get(at + 1), Some(romacs_display_protocol::FrameGlyph::Char { .. })) { frame.rows.remove(at + 1); }
                        if run_slot.is_some_and(|slot| run[slot].2.is_some()) { set_glyph_box_edges(frame, at, box_edges); }
                    }
                    None => frame.add_char(shown, (left, y, row), (width, height, ascent), id, box_edges),
                }
            }
        }
    }
}

/// Emit BAND's glyphs and box-run edges into FRAME.
pub(crate) fn paint_band_glyphs(frame: &mut FrameGlyphBuilder<'_>, band: &Marked, chars: &[(usize, char, usize)], places: &[Option<(f32, f32)>],
                     char_pill: &[Option<usize>], pills: &[(usize, [u8; 3], FaceId)],
                     (base, realized, glyphless): (u32, &[std::rc::Rc<faces::Realized>], &Glyphless)) {
    let (text, face, bounds, background) = (band.text, band.face, band.bounds, band.faces[band.face].background);
    let [_, centre_marker, _, right_marker, _] = band.marks.zones(text);
    // A floating pill draws its outline as its pill's border, no box.
    let box_of = |index: usize| band.faces[index].decor.boxed.filter(|_| band.shape != HeaderShape::Float);
    let (band_box, boxes) = (box_of(face), box_of(face).is_some() || chars.iter().any(|c| box_of(c.2).is_some()));
    let row_ascent = if boxes { chars.iter().map(|c| realized[c.2].metrics.0).fold(realized[face].metrics.0, f32::max) } else { 0.0 };
    // The row of text centred in the band's text box, its room above and below.
    let line = chars.iter().map(|c| realized[c.2].metrics.1).fold(realized[face].metrics.1, f32::max);
    let top = band.text_top(line);
    let id_of = |i: usize| FaceId::new(base + u32::try_from(i).unwrap_or(0));
    let (band_id, row) = (id_of(face), frame.slot_row(bounds.y));
    let mut items: Vec<BandItem> = Vec::with_capacity(chars.len() + 2);
    let mut run: Vec<(f32, f32, Option<romacs_layout_input::BoxLine>)> = vec![];
    let push_fill = |items: &mut Vec<BandItem>, run: &mut Vec<_>, from: f32, to: f32| {
        if band_box.is_some() && to > from {
            let slot = run.len();
            run.push((from, to - from, band_box));
            items.push(BandItem::Fill { left: from, width: to - from, run_slot: slot });
        }
    };
    let mut filled = bounds.x + band.accent.map_or(0.0, |_| BAND_ACCENT);
    for (i, (&(_, shown, index), place)) in chars.iter().zip(places).enumerate() {
        let Some((x, width)) = *place else { continue };
        if centre_marker.contains(&i) || right_marker.contains(&i) { continue; }
        let (y, ascent, height) = if boxes { (bounds.y, row_ascent + top, bounds.height) } else { (bounds.y + top, realized[index].metrics.0, realized[index].metrics.1) };
        let (left, id) = (bounds.x + x, char_pill[i].map_or_else(|| id_of(index), |s| pills[s].2));
        push_fill(&mut items, &mut run, filled, left);
        let own = box_of(index);
        if own.is_none() && band_box.is_some() { push_fill(&mut items, &mut run, left, left + width); }
        let run_slot = (boxes && (own.is_some() || band_box.is_none())).then(|| { let slot = run.len(); run.push((left, width, own)); slot });
        items.push(BandItem::Char { shown, index, left, y, width, height, ascent, id, run_slot });
        filled = filled.max(left + width);
    }
    push_fill(&mut items, &mut run, filled, bounds.x + bounds.width);
    let run_edges = if boxes { band_run_edges(&run) } else { vec![] };
    emit_band_items(frame, items, &run, &run_edges, (bounds, background, band_id, row, boxes, glyphless));
}

#[cfg(test)]
mod bars_tests {
    use super::*;
    use romacs_display_protocol::font::{ResolvedCharGlyph, ResolvedFontId, ResolvedGlyphId};
    use romacs_layout_input::{BoxLine, FaceHandle, FaceRun};

    #[test]
    fn clone_band_faces_only_clones_referenced_faces_and_band_chars() {
        let mut frame = FrameGlyphBuffer::new();
        for i in 0..200u32 {
            frame.set_face_with_font(FaceId::new(i), romacs_display_protocol::Color::WHITE, Some(romacs_display_protocol::Color::BLACK), "Iosevka", 400, false, 16.0, 0, None, 0, None, 0, None);
            let chars = frame.char_fonts.entry(FaceId::new(i)).or_default();
            for c in 'a'..='z' {
                chars.insert(c, ResolvedCharGlyph { resolved_font_id: ResolvedFontId(1), glyph_id: ResolvedGlyphId::new(c as u32), advance_px: 8.0 });
            }
        }
        let band = TextSlice {
            utf8: "hi!".into(),
            face_runs: vec![FaceRun { bytes: 0..2, face: FaceHandle(7) }],
            raw: vec![],
            extends: vec![],
        };
        let bg = romacs_display_protocol::Color::rgb(0.1, 0.2, 0.3);
        clone_band_faces(&mut frame, &band, 3, (0, 200), bg).unwrap();
        // Only faces 3 (default) and 7 (run) cloned into 203 and 207.
        assert!(frame.faces.contains_key(&FaceId::new(203)));
        assert!(frame.faces.contains_key(&FaceId::new(207)));
        assert!(!frame.faces.contains_key(&FaceId::new(200)));
        assert!(!frame.faces.contains_key(&FaceId::new(205)));
        assert_eq!(frame.faces[&FaceId::new(207)].background, bg);
        // Only 'h' and 'i' cloned for face 207 (not all 26 letters); none for 203 since '!' wasn't in char_fonts.
        assert_eq!(frame.char_fonts[&FaceId::new(207)].len(), 2);
        assert!(frame.char_fonts[&FaceId::new(207)].contains_key(&'h'));
        assert!(frame.char_fonts[&FaceId::new(207)].contains_key(&'i'));
        assert!(!frame.char_fonts.contains_key(&FaceId::new(203)));
    }

    #[test]
    fn band_run_edges_computes_joined_box_runs() {
        use romacs_display_protocol::BoxVerticalEdges as E;
        let b = Some(BoxLine { horizontal: 1, vertical: 1, color: None, style: 0 });
        let run = vec![(0.0, 8.0, b), (8.0, 8.0, b), (16.0, 8.0, b), (30.0, 8.0, b), (38.0, 8.0, None)];
        assert_eq!(band_run_edges(&run), vec![E::Left, E::Neither, E::Right, E::Both, E::Both]);
    }
}
