//! A window laid out whole. Every face of its table is realised into the
//! frame, and the walk from the window start's line breaks rows and emits
//! glyphs independently of the line cache. Measurement shares its geometry.
mod walk;

use crate::chrome::Chrome;
use crate::{BoxStep, Glyphless, Metrics, Shown, advance, box_step, color, escaped, face_at, faces,
            fringe, glyphless, ink, is_icon, new_frame, px, shown, shows_glyphs, underline_placement,
            validate_runs, warn_once, window};
use romacs_display_protocol::{Color, DisplayWindowId, FaceId, FrameGlyphBuffer, FrameGlyphBuilder, GlyphRowRole, Rect};
use romacs_font::{FontRequest, FontResolver, publish_face_text};
use romacs_layout_input::{Decor, Face, FaceHandle, MeasureInput, Measured, NoFont, StretchWidth, TextSlice,
                          UnderlineRules, WindowEnd, WindowSnapshot, stretch_advance, tab_advance};

/// Paint SNAPSHOT at OX, OY, letting text ink reach into PADDING.
pub(super) fn append_window(snapshot: &WindowSnapshot, frame: &mut FrameGlyphBuilder<'_>, resolver: &mut FontResolver, (ox, oy): (f32, f32),
                            padding: ink::Room, cursor: Option<(bool, Color)>, no_font: &NoFont) -> Result<WindowEnd, String> {
    if window::validate(snapshot)? {
        return Ok(WindowEnd { id: snapshot.id, end: snapshot.start_byte, visible_end: snapshot.start_byte, body_height: 0.0, rows: vec![], origin_y: 0.0, point: None });
    }
    let face_base = frame.faces.keys().map(|id| id.get() + 1).max().unwrap_or(0);
    let (metrics, glyphless) = window_faces(snapshot, frame, resolver, face_base, no_font)?;
    if face_base == 0 { frame.char_height = metrics[0].1; frame.char_width = metrics[0].2; }
    // A band is as tall as its tallest face.
    let band_height = |band: &Option<TextSlice>, face: FaceHandle| band.as_ref().map_or(0.0, |band| {
        std::iter::once(face.0 as usize)
            .chain(band.face_runs.iter().map(|run| run.face.0 as usize))
            .map(|index| metrics[index].1)
            .fold(0.0_f32, f32::max)
    });
    let header = band_height(&snapshot.header_line, snapshot.header_line_face);
    let mode = band_height(&snapshot.mode_line, snapshot.mode_line_face);
    let body = (px::of(snapshot.height) - header - mode).max(0.0);
    let area = Rect::new(ox, oy + header, px::of(snapshot.width), body);
    let window = DisplayWindowId::new(i64::try_from(snapshot.id).map_err(|e| e.to_string())?);
    frame.set_draw_context(window, GlyphRowRole::Text, Some(area));
    let chrome = Chrome { snapshot, window, area, face_base, metrics: &metrics, glyphless: &glyphless };
    let (end, marks, rect) = walk::layout(&chrome, frame, resolver, padding);
    chrome.paint(frame, &end.rows, &marks, end.end == snapshot.text.utf8.len(), (cursor, rect), (oy, header))?;
    Ok(end)
}

/// Publish the faces used by the text, bands, line numbers and fringes.
fn window_faces(snapshot: &WindowSnapshot, frame: &mut FrameGlyphBuilder<'_>, resolver: &mut FontResolver,
                face_base: u32, no_font: &NoFont) -> Result<(Vec<Metrics>, Glyphless), String> {
    let bands = [(&snapshot.header_line, snapshot.header_line_face), (&snapshot.mode_line, snapshot.mode_line_face)];
    let mut slices = vec![(&snapshot.text, 0)];
    slices.extend(bands.iter().filter_map(|(band, face)| Some(((*band).as_ref()?, face.0))));
    let mut face_text = face_text(snapshot.faces.len(), &slices);
    if let Some(numbers) = &snapshot.line_numbers {
        for face in [numbers.face, numbers.current] { face_text[face.0 as usize].push_str("0123456789 "); }
    }
    // A display table's truncation and continuation glyphs show in the default face.
    face_text[0].extend(snapshot.chrome.line_glyphs.iter().flatten());
    // Each band's own face sets its height even where no character uses it.
    let band_faces: Vec<usize> = bands.iter().filter(|(band, _)| band.is_some()).map(|(_, face)| face.0 as usize)
        .chain(fringe::bitmap_faces(&snapshot.chrome))
        .chain(snapshot.text.extends.iter().map(|e| e.face.0 as usize)).collect();
    realize_faces(&snapshot.faces, &face_text, |index| band_faces.contains(&index), (frame, face_base), resolver, snapshot.underline_rules, no_font)
}

/// Whether any character of TEXT shows in a face of FACES with a box: the
/// default face's, or a run's.  A window's face table is the frame's, so
/// most of its boxed faces show nowhere in its text.
fn shows_box(faces: &[Face], text: &TextSlice) -> bool {
    let boxed = |index: usize| faces.get(index).is_some_and(|face| face.decor.boxed.is_some());
    boxed(0) || text.face_runs.iter().any(|run| boxed(run.face.0 as usize))
}

/// What the character CH at BYTE of TEXT shows as, STRETCH the snapshot's
/// stretch there, INSIDE the end of the composed sequence the characters
/// before it began (updated when one begins here), in face ID of nominal
/// advance CELL. A sequence is as wide as the glyph its representative
/// character has (`representative_char_for_cluster`).
#[inline]
fn shown_at(text: &TextSlice, (byte, ch): (usize, char), stretch: Option<StretchWidth>, inside: &mut usize,
            frame: &FrameGlyphBuffer, id: FaceId, cell: f32) -> Shown {
    if let Some(width) = stretch { return Shown::Stretch(width); }
    // No sequence starts at, or holds, an ASCII character.
    if ch.is_ascii() { return shown(ch, text.is_raw(byte)); }
    sequence_at(text, byte, ch, inside, frame, id, cell)
}

/// `shown_at` for a character beyond ASCII, out of the ASCII text's way.
#[inline(never)]
fn sequence_at(text: &TextSlice, byte: usize, ch: char, inside: &mut usize, frame: &FrameGlyphBuffer, id: FaceId, cell: f32) -> Shown {
    if byte < *inside { return Shown::Inside; }
    let raw = text.is_raw(byte);
    if !raw && let Some(end) = romacs_layout_input::cluster::cluster_end(&text.utf8, byte) {
        *inside = end;
        let representative = romacs_font::cluster::representative_char_for_cluster(&text.utf8[byte..end]);
        return Shown::Composed { end, advance: representative.map_or(cell, |c| advance(frame, id, c, cell)) };
    }
    shown(ch, raw)
}

/// The advance of SHOWN in face ID (CELL wide, SPACE its space's width)
/// at row X, line x `LINE_X`, on a row whose text starts at X0: a TAB to
/// its next stop as from after the line number, a stretch as GNU's (up to
/// `LAST_X` on a continued row), glyphs by their own advances.
fn shown_advance(frame: &FrameGlyphBuffer, shown: &Shown, id: FaceId, (_, _, cell, space): Metrics, tab_width: u32,
                 (x, line_x, x0): (f32, f32, f32), last_x: Option<f32>) -> f32 {
    match shown {
        Shown::Tab => px::narrow(tab_advance(f64::from(line_x - x0), f64::from(space), tab_width)),
        Shown::Stretch(width) => px::narrow(stretch_advance(*width, f64::from(x), f64::from(line_x), last_x.map(f64::from))),
        Shown::Image(image) => px::signed(image.width),
        Shown::Glyphs(glyphs) => glyphs.chars().map(|glyph| advance(frame, id, glyph, cell)).sum(),
        Shown::Composed { advance, .. } => *advance,
        Shown::Inside => 0.0,
    }
}

/// GNU's word wrap (`move_it_in_display_line_to`), one row ahead of the
/// layout: the bytes where a `word-wrap` window's rows break, from ROW, a
/// line start. A row breaks when its next glyph would pass `LAST_X`, at its
/// last wrap point, the first glyph after whitespace (a space or TAB, as
/// `wrap_flips` classes the snapshot's elements), or
/// with none at that glyph; the next row continues the line from there,
/// its TABs stopping as from the line's start (a TAB that does not fit,
/// from the text area's edge). Rows are found only as the layout reaches
/// them, so a long line costs what the window shows.
struct WordBreaks { row: usize, continued: f32, next: Option<usize>, done: bool, boxes: bool, box_open: bool }

impl WordBreaks {
    /// Whether a row breaks at BYTE; BYTEs ascend.
    fn at(&mut self, byte: usize, chrome: &Chrome<'_>, frame: &FrameGlyphBuffer, last_x: f32) -> bool {
        while !self.done && self.next.is_none_or(|next| next < byte) {
            self.next = self.row_break(chrome, frame, last_x);
            self.done = self.next.is_none();
        }
        self.next == Some(byte)
    }

    /// The next break after the rows already found, or None at the text's end.
    fn row_break(&mut self, chrome: &Chrome<'_>, frame: &FrameGlyphBuffer, last_x: f32) -> Option<usize> {
        let snapshot = chrome.snapshot;
        let text = &snapshot.text.utf8;
        let stretch_at = |byte: usize| snapshot.stretches.binary_search_by_key(&byte, |s| s.byte).ok().map(|i| snapshot.stretches[i].width);
        let image_at = |byte: usize| snapshot.images.binary_search_by_key(&byte, |i| i.byte).ok().map(|i| snapshot.images[i]);
        while self.row < text.len() {
            let (row, x0) = (self.row, chrome.gutter(self.row).0);
            let (mut x, mut hpos, mut may_wrap, mut wrap_at) = (x0, 0usize, false, None::<(usize, f32, bool)>);
            let (mut end, mut inside) = (None, 0);
            for (byte, ch) in text[row..].char_indices().map(|(at, ch)| (row + at, ch)) {
                if ch == '\n' { end = Some((byte + 1, None)); self.box_open = false; break; }
                let whitespace = (ch == ' ' || ch == '\t') != snapshot.wrap_flips.binary_search_by_key(&byte, |&at| at as usize).is_ok();
                // The box state before BYTE, where the row may restart.
                let before = self.box_open;
                if may_wrap && !whitespace { wrap_at = Some((byte, x, before)); }
                may_wrap = whitespace;
                let handle = face_at(&snapshot.text, byte, 0);
                let index = handle as usize;
                let metrics = chrome.metrics[index];
                let id = FaceId::new(chrome.face_base + handle);
                let shown = match image_at(byte) {
                    Some(image) => Shown::Image(image),
                    None => shown_at(&snapshot.text, (byte, ch), stretch_at(byte), &mut inside, frame, id, metrics.2),
                };
                // A box run's sides count as painting counts them.
                let step = if self.boxes { box_step(&snapshot.faces, &snapshot.text, (0, index), (byte, ch), shows_glyphs(&shown), self.box_open, false) } else { BoxStep::NONE };
                self.box_open = step.open;
                let advance = shown_advance(frame, &shown, id, metrics, snapshot.tab_width, (x, x + self.continued, x0), Some(last_x))
                    + step.lead + step.trail;
                // No row breaks inside a composed sequence.
                if hpos > 0 && x + advance > last_x && !matches!(shown, Shown::Inside) {
                    let (at, x, open) = wrap_at.unwrap_or((byte, if matches!(shown, Shown::Tab) { last_x } else { x }, before));
                    self.box_open = open;
                    end = Some((at, Some(x)));
                    break;
                }
                if !matches!(shown, Shown::Stretch(_)) || advance > 0.0 { hpos += 1; }
                x += advance;
            }
            match end {
                None => { self.row = text.len(); }
                Some((at, None)) => { (self.row, self.continued) = (at, 0.0); }
                Some((at, Some(x))) => { (self.row, self.continued) = (at, self.continued + x); return Some(at); }
            }
        }
        None
    }
}

/// Each face's painted characters. Publishing the whole window for every
/// color-only face multiplies Unicode bindings by the face-table size,
/// even when those faces are unused.
pub(super) fn face_text(faces: usize, slices: &[(&TextSlice, u32)]) -> Vec<String> {
    let mut text = vec![String::new(); faces];
    // The continuation and truncation glyphs, in the default face.
    text[0].push_str("\\$");
    for (slice, default) in slices {
        // A composed sequence's characters are all its first one's face's,
        // which draws it (and needs its representative's font).
        let mut inside = 0;
        for (byte, ch) in slice.utf8.char_indices() {
            if byte < inside { continue; }
            let face = &mut text[face_at(slice, byte, *default) as usize];
            if !ch.is_ascii() && !slice.is_raw(byte) && let Some(end) = romacs_layout_input::cluster::cluster_end(&slice.utf8, byte) {
                face.push_str(&slice.utf8[byte..end]);
                inside = end;
                continue;
            }
            match shown(ch, slice.is_raw(byte)) {
                Shown::Tab | Shown::Stretch(_) | Shown::Image(_) => face.push(' '),
                Shown::Glyphs(glyphs) => face.extend(glyphs.chars()),
                Shown::Composed { .. } | Shown::Inside => face.push(ch),
            }
        }
    }
    text
}

/// Each face's ascent, height, nominal advance and space width, as
/// `realize_face' publishes it from FACE_BASE on, and the glyphless glyphs
/// of the characters no font has (`glyphless'), in faces published above
/// every copy of the table a window's bands make. A face no character uses
/// is not published, except the default and those KEEP accepts; its
/// metrics are unused.
pub(super) fn realize_faces(faces: &[Face], face_text: &[String], keep: impl Fn(usize) -> bool, (frame, face_base): (&mut FrameGlyphBuffer, u32),
                            resolver: &mut FontResolver, rules: UnderlineRules, no_font: &NoFont) -> Result<(Vec<Metrics>, Glyphless), String> {
    let mut metrics = Vec::new();
    let mut glyphless = Glyphless::default();
    let len = u32::try_from(faces.len()).map_err(|e| e.to_string())?;
    // Above a window's band copies (face_base + 1 and 2 tables): each
    // face's digit and box-line faces, then two copies of its digit face.
    let derived = len.checked_mul(3).and_then(|n| n.checked_add(face_base)).ok_or("too many faces")?;
    glyphless.end = len.checked_mul(4).and_then(|n| n.checked_add(derived)).ok_or("too many faces")?;
    let id_at = |base: u32, index: usize| u32::try_from(index).ok().and_then(|i| base.checked_add(i)).map(FaceId::new).ok_or("too many faces");
    for (index, face) in faces.iter().enumerate() {
        if index != 0 && !keep(index) && face_text[index].is_empty() {
            metrics.push((0.0, 0.0, 0.0, 0.0));
            continue;
        }
        let id = id_at(face_base, index)?;
        let realized = realize_face(face, faces.first(), id, &face_text[index], frame, resolver, rules)?;
        metrics.push(realized.metrics);
        if realized.unresolved.is_empty() { continue; }
        // GNU's no-font glyph (produce_glyphless_glyph), its code in
        // `glyphless-char' (the character's face at 0.6 of its height) and
        // its box in the face's foreground.
        let (digits, line) = (id_at(derived, 2 * index)?, id_at(derived, 2 * index + 1)?);
        let spare = [id_at(derived, 2 * faces.len() + 2 * index)?, id_at(derived, 2 * faces.len() + 2 * index + 1)?];
        let small = Face { pixel_size: (face.pixel_size * glyphless::DIGIT_SCALE).round().max(1.0), decor: Decor::default(), ..face.clone() };
        let shown: String = realized.unresolved.iter().filter_map(|&ch| glyphless::text_of(no_font, ch)).collect();
        let digit_face = realize_face(&small, None, digits, &shown, frame, resolver, UnderlineRules::default()).ok();
        let fg = color(face.foreground);
        frame.set_face_with_font(line, fg, Some(fg), &face.family, face.weight, face.italic, face.pixel_size, 0, None, 0, None, 0, None);
        let primary = frame.fonts[&realized.primary].clone();
        let digit_font = digit_face.as_ref().map(|d| frame.fonts[&d.primary].clone());
        let base_width = px::whole(resolver.ink_extents(&primary, "x").map_or(realized.metrics.2, |x| x.width));
        let base = glyphless::Base { ascent: px::whole(primary.ascent_px), descent: px::whole(primary.descent_px), width: base_width };
        let shown_in = glyphless::Faces { digits: digit_face.as_ref().map(|d| (digits, d.metrics.2)), line, spare };
        for &ch in &realized.unresolved {
            let mut extents = |text: &str| digit_font.as_ref().and_then(|font| resolver.ink_extents(font, text));
            let glyph = glyphless::layout(no_font, ch, base, &mut extents);
            glyphless.bind(frame, (index, id), &primary, ch, glyph, shown_in);
        }
    }
    Ok((metrics, glyphless))
}

/// What `realize_face` made of one face: its metrics, its primary font,
/// and the characters of its text no installed font has a glyph for.
struct Realized {
    metrics: Metrics,
    primary: romacs_display_protocol::font::ResolvedFontId,
    unresolved: Vec<char>,
}

/// Publish FACE as ID with its font, binding the characters of TEXT, and
/// its metrics: its ascent, height, nominal advance and space width.
/// Nothing here stops the display: a face whose font cannot be had falls
/// back to the DEFAULT face's family and then to `monospace` (GNU falls
/// back to the frame's font), a font without a positive advance to its
/// space or half its size, and a character no font has is left for the
/// caller to show glyphless.
fn realize_face(face: &Face, default: Option<&Face>, id: FaceId, text: &str, frame: &mut FrameGlyphBuffer, resolver: &mut FontResolver,
                rules: romacs_layout_input::UnderlineRules) -> Result<Realized, String> {
    let line = |line: Option<romacs_layout_input::Line>| line.map_or((0, None), |l| (l.style, l.color.map(color)));
    let ((underline, underline_color), (strike, strike_color), (overline, overline_color)) =
        (line(face.decor.underline), line(face.decor.strike), line(face.decor.overline));
    // Icons and the ellipsis are bound apart (`faces::bound_apart`).
    let apart = faces::bound_apart;
    let plain: std::borrow::Cow<str> = if text.chars().any(apart) { text.chars().filter(|&c| !apart(c)).collect::<String>().into() } else { text.into() };
    let (request, published) = faces::resolve_family(face, faces::fallback_of(default), |request| {
        frame.set_face_with_font(id, color(face.foreground), Some(color(face.background)), &request.family, face.weight, face.italic,
                                 request.pixel_size, underline, underline_color, strike, strike_color, overline, overline_color);
        publish_face_text(resolver, frame, id, request, &plain)
    })?;
    let mut unresolved: Vec<char> = published.unresolved.iter().map(|&(ch, _)| ch).collect();
    for icon in text.chars().filter(|&c| is_icon(c)) {
        match crate::resolve_icon(resolver, &request, icon) {
            Ok(resolution) => {
                frame.fonts.entry(resolution.font.id).or_insert_with(|| resolution.font.clone());
                frame.char_fonts.entry(id).or_default().insert(icon, resolution.glyph);
            }
            Err(error) => {
                warn_once(format!("icon U+{:04X} shows glyphless: {error}", icon as u32));
                unresolved.push(icon);
            }
        }
    }
    for (ch, error) in &published.unresolved { warn_once(format!("U+{:04X} shows glyphless: {error}", *ch as u32)); }
    let font = &frame.fonts[&published.primary];
    let placement = underline_placement(face, font, rules);
    if let Some(published) = frame.faces.get_mut(&id) {
        (published.underline_placement, published.underline_thickness) = placement;
        (published.font_ascent, published.font_descent) = (px::whole(font.ascent_px), px::whole(font.descent_px));
    }
    let (ascent, height) = (font.ascent_px, (font.ascent_px + font.descent_px).ceil());
    let (space, per_glyph) = (font.space_advance_px, font.glyph_advance.cell_advance_px().is_none());
    let mut cell = font.glyph_advance.cell_advance_px().unwrap_or(space);
    if !cell.is_finite() || cell <= 0.0 {
        warn_once(format!("font {:?} has no positive nominal advance", font.family));
        cell = if space.is_finite() && space > 0.0 { space } else { (request.pixel_size / 2.0).round().max(1.0) };
    }
    if per_glyph { bind_ascii(frame, resolver, id, &request, text); }
    if text.contains(faces::ELLIPSIS) && !faces::bind_ellipsis(frame, id, &request, cell, resolver) { unresolved.push(faces::ELLIPSIS); }
    // A box's edges outside the text grow the face's row by their width
    // above and below (produce_glyphs: `it->ascent += thick').
    let thick = face.decor.boxed.map_or(0.0, |b| f32::from(b.horizontal.max(0)));
    if let Some(boxed) = face.decor.boxed && let Some(published) = frame.faces.get_mut(&id) {
        use romacs_display_protocol::face::{BoxLineWidth, BoxType};
        published.box_type = BoxType::from_gnu_code(boxed.style).unwrap_or(BoxType::Line);
        published.box_line_width = BoxLineWidth::from_gnu(i32::from(boxed.horizontal));
        published.box_vertical_line_width = Some(BoxLineWidth::from_gnu(i32::from(boxed.vertical.unsigned_abs())));
        published.box_color = boxed.color.map(color);
    }
    Ok(Realized { metrics: (ascent + thick, height + 2.0 * thick, cell, space), primary: published.primary, unresolved })
}

/// Bind each printable ASCII character of TEXT once, in code order.
fn bind_ascii(frame: &mut FrameGlyphBuffer, resolver: &mut FontResolver, id: FaceId, request: &FontRequest, text: &str) {
    // Dual-width fonts such as Iosevka report per-glyph advances. The
    // nominal space is only the frame column metric; text uses the
    // resolver's exact cached advance, including ASCII.
    let mut seen = [false; 128];
    for byte in text.bytes().filter(|b| b.is_ascii() && !b.is_ascii_control()) { seen[usize::from(byte)] = true; }
    for ch in (0u8..128).filter(|&b| seen[usize::from(b)]).map(char::from) {
        match resolver.resolve_char(request, ch) {
            Ok(binding) => {
                frame.fonts.insert(binding.font.id, binding.font);
                frame.char_fonts.entry(id).or_default().insert(ch, binding.glyph);
            }
            Err(error) => warn_once(format!("{ch:?} in {:?}: {error}", request.family)),
        }
    }
}

/// The ascent and height CH adds to its row (`gui_produce_glyphs`): those of
/// the font it is shown in, which a character outside face ID's font takes
/// from its fontset; FACE's otherwise, as for every ASCII character.
fn font_rise(frame: &FrameGlyphBuffer, id: FaceId, ch: char, face: (f32, f32)) -> (f32, f32) {
    if ch.is_ascii() { return face; }
    let font = frame.char_fonts.get(&id).and_then(|chars| chars.get(&ch)).and_then(|glyph| frame.fonts.get(&glyph.resolved_font_id));
    font.filter(|f| f.family != romacs_icon_font::FAMILY).map_or(face, |font| { let ascent = font.ascent_px.round(); (ascent, ascent + font.descent_px.round()) })
}

/// The ascent and height a character adds to its row, shown as SHOWN at
/// byte AT of TEXT: a composed sequence's are its representative's, whose
/// font shows it (`shown_at`), and a character within one takes them
/// (CLUSTER); others show nothing of a font.
fn shown_rise(frame: &FrameGlyphBuffer, id: FaceId, (text, at, ch): (&str, usize, char), shown: &Shown, face: (f32, f32), cluster: &mut (f32, f32)) -> (f32, f32) {
    match shown {
        Shown::Glyphs(_) => font_rise(frame, id, ch, face),
        Shown::Composed { end, .. } => {
            let representative = romacs_font::cluster::representative_char_for_cluster(&text[at..*end]).unwrap_or(ch);
            *cluster = font_rise(frame, id, representative, face);
            *cluster
        }
        Shown::Inside => *cluster,
        _ => face,
    }
}

/// Lay INPUT out as `append_window` paints its text, without presenting
/// it: the advance and face row height of each character, from the same
/// face realization and advances. A TAB answers its face's space, from
/// which the caller makes its stretch (`tab_advance`); another control
/// character, its escape's glyphs.
pub(super) fn measure_inner(input: &MeasureInput, resolver: &mut FontResolver) -> Result<Measured, String> {
    resolver.set_selection_state(input.font_selection);
    resolver.set_alternative_state(input.font_alternatives.clone());
    resolver.set_fontsets(input.fontsets.clone());
    if input.faces.is_empty() { return Err("missing face".into()); }
    validate_runs(&input.text, input.faces.len())?;
    let mut frame = new_frame(1, 1, 1, 1, romacs_display_protocol::font::FontCatalogGeneration::INITIAL)?;
    let face_text = face_text(input.faces.len(), &[(&input.text, 0)]);
    // A face no character uses answers no row height (0).
    let (metrics, _) = realize_faces(&input.faces, &face_text, |_| false, (&mut frame, 0), resolver, UnderlineRules::default(), &input.no_font)?;
    let pixels = |value: f32| if value.fract() == 0.0 && (0.0..=px::of(u32::MAX)).contains(&value) { Ok(px::extent(value)) }
        else { Err(format!("fractional or negative advance {value}")) };
    let face_heights = metrics.iter().map(|m| pixels(m.1)).collect::<Result<Vec<_>, _>>()?;
    let face_ascents: Vec<u32> = metrics.iter().map(|m| px::extent(m.0.round())).collect();
    let mut glyphs = Vec::with_capacity(input.text.utf8.len());
    let mut ascents = Vec::with_capacity(input.text.utf8.len());
    let mut fallback = Vec::with_capacity(input.text.utf8.len());
    let mut cluster_rise = (px::of(face_ascents[0]), px::of(face_heights[0]));
    let mut inside = 0;
    // A box run's outside side edges add to its first and last glyphs'
    // advances, as append_window paints them.
    let (boxes, mut box_open) = (shows_box(&input.faces, &input.text), false);
    for (byte, ch) in input.text.utf8.char_indices() {
        if ch == '\n' { glyphs.push((0, face_heights[0])); ascents.push(face_ascents[0]); fallback.push(false); box_open = false; continue; }
        let handle = face_at(&input.text, byte, 0);
        let index = handle as usize;
        let (_, _, cell, space) = metrics[index];
        let id = FaceId::new(handle);
        let shown = shown_at(&input.text, (byte, ch), None, &mut inside, &frame, id, cell);
        let step = if boxes { box_step(&input.faces, &input.text, (0, index), (byte, ch), shows_glyphs(&shown), box_open, false) } else { BoxStep::NONE };
        box_open = step.open;
        let width = step.lead + step.trail + match shown {
            Shown::Tab | Shown::Stretch(_) | Shown::Image(_) => space,
            Shown::Glyphs(shown) => shown.chars().map(|glyph| advance(&frame, id, glyph, cell)).sum::<f32>(),
            Shown::Composed { advance, .. } => advance,
            Shown::Inside => 0.0,
        };
        let face = (px::of(face_ascents[index]), px::of(face_heights[index]));
        let (ascent, height) = if escaped(&input.text, byte, ch) { face } else { shown_rise(&frame, id, (&input.text.utf8, byte, ch), &shown, face, &mut cluster_rise) };
        glyphs.push((pixels(width)?, pixels(height)?));
        ascents.push(px::extent(ascent));
        fallback.push((ascent, height) != face);
    }
    Ok(Measured { glyphs, face_heights, ascents, face_ascents, fallback })
}
