//! Floating pane headers (`romacs-pane-header` `float`): a pane that wants
//! one shows no band at all, its body full-bleed and never reflowed as the
//! focus moves; off the active pane, its segments float as one compact
//! outlined pill in its body's top left corner (`HeaderShape::Float`), over
//! its images and surfaces, where a click selects the pane
//! (`float_pill_at`). Its row is measured apart from the ordinary headers'
//! (`float_header_height`), so it never changes their height.
use super::headers::HeaderPlace;
use super::render::{BarFaces, HeaderBand, PieceOut, kept_pieces};
use super::spec::HeaderLook;
use crate::{Result, Value, Vm, window::HeaderPlacement};
use romacs_display_protocol::{Point, Rect, px};
use romacs_layout_input::{BandMarks, FaceHandle, HeaderShape, Pill, PlacedWindowSnapshot, Segment};

/// How far a floating pill stays from its pane's body's left and top edges.
pub(super) const FLOAT_INSET_X: u32 = 8;
pub(super) const FLOAT_INSET_Y: u32 = 8;

/// The narrowest room a floating pill is placed in: a narrower pane shows none.
const FLOAT_MIN_WIDTH: u32 = 48;

/// The most columns a floating pill's buffer name takes.
const FLOAT_NAME_MAX: usize = 32;

/// The face of a floating pill, its background and its name's foreground.
pub(super) const FLOAT_FACE: &str = "romacs-pane-header-float";

/// The face whose foreground outlines a floating pill.
const FLOAT_BORDER_FACE: &str = "romacs-pane-header-float-border";

/// The segment that wraps a floating header's whole text in its one pill;
/// its own segments named over it, on no pill of their own.
pub(super) const FLOAT_SEGMENT: &str = "float";

/// MARKS over a floating header's first LEN bytes as one pill: PILL across
/// all of it, first (`FLOAT_SEGMENT`), its segments on none of their own,
/// so whatever its segments it paints and hits as one contiguous pill.
pub(super) fn float_marks(marks: &mut BandMarks, len: usize, pill: Option<Pill>) {
    for segment in &mut marks.segments { segment.pill = None; }
    if len > 0 && pill.is_some() {
        marks.segments.insert(0, Segment { bytes: 0..len, name: FLOAT_SEGMENT.into(), pill });
    }
}

/// PIECES, a floating header's, as COLUMNS keep them (`kept_pieces`),
/// pruned before they are padded: one blank either end of the text that
/// shows and one where an alignment (an empty unnamed piece) parts two
/// texts that show, room for each kept from the columns; nothing at all,
/// so no pill, where no text shows.
pub(super) fn float_pieces(pieces: Vec<PieceOut>, columns: usize) -> Vec<PieceOut> {
    let parting = |piece: &PieceOut| piece.name.is_none() && piece.text.is_empty();
    let keep = kept_pieces(&pieces, columns.saturating_sub(2 + pieces.iter().filter(|p| parting(p)).count()));
    let (mut out, mut gap) = (Vec::with_capacity(pieces.len() + 2), false);
    for (piece, kept) in pieces.into_iter().zip(keep) {
        if parting(&piece) { gap = !out.is_empty(); continue; }
        if !kept || piece.text.is_empty() { continue; }
        if out.is_empty() || gap { out.push(PieceOut::blank()); }
        gap = false;
        out.push(piece);
    }
    if !out.is_empty() { out.push(PieceOut::blank()); }
    out
}

/// The columns a floating pill's buffer name keeps in a header of COLUMNS:
/// `FLOAT_NAME_MAX`, or half of them where that is fewer.
pub(super) fn float_name_limit(columns: usize) -> usize {
    (columns / 2).clamp(4, FLOAT_NAME_MAX)
}

/// The span of TEXT's pilled segments in MARKS, placed by PLACES: from the
/// first visible character to the last's right edge, as `band_pills`
/// paints them; none when no pilled character shows.
fn pill_span(marks: &BandMarks, text: &str, places: &[Option<(f32, f32)>]) -> Option<(f32, f32)> {
    let starts: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    marks.segments.iter().filter(|s| s.pill.is_some()).flat_map(|s| {
        let (first, end) = (starts.partition_point(|&at| at < s.bytes.start), starts.partition_point(|&at| at < s.bytes.end));
        places.get(first..end).unwrap_or_default().iter().flatten().copied()
    }).fold(None, |span, (x, width)| Some(span.map_or((x, x + width), |(a, b): (f32, f32)| (a.min(x), b.max(x + width)))))
}

impl HeaderPlace {
    /// Where the inactive window PLACED floats its
    /// pill (`HeaderPlacement::FloatUnfocused`): inset alike from its
    /// body's left and top edges, past its fringe and margin, a floating
    /// pill's height (`float_header_height`), across the width its insets
    /// leave of its body. None for a window that wants none or is too
    /// small to hold one.
    pub(super) fn floating(placed: &PlacedWindowSnapshot, height: u32, column: u32) -> Option<Self> {
        let width = placed.snapshot.width.saturating_sub(2 * FLOAT_INSET_X);
        if width < FLOAT_MIN_WIDTH || placed.snapshot.height < height + 2 * FLOAT_INSET_Y { return None; }
        let look = HeaderLook { shape: HeaderShape::Float, ..HeaderLook::default() };
        let columns = usize::try_from(width / column.max(1)).unwrap_or(0);
        let rect = (placed.x + FLOAT_INSET_X, placed.y + FLOAT_INSET_Y, width, height);
        Some(Self { id: placed.snapshot.id, look, rect, columns })
    }
}

impl Vm {
    /// The height of a floating pill: the row of
    /// `romacs-pane-header-float` as the host measures it, again at each
    /// face revision, whether or not a pill shows now (a smaller face lets
    /// a short pane hold one again at once), a canonical line before a
    /// host lays the frame out; and its room (`HeaderShape::room`). The
    /// ordinary headers' row takes no part, nor the face's box, which a
    /// pill never draws (its border outlines it).
    pub(super) fn float_header_height(&mut self) -> Result<u32> {
        let room = HeaderShape::Float.room();
        if !self.display_state.hosted || !self.has_layout_host() { return Ok(self.window_state.line + room); }
        let mut face = self.display_face(FLOAT_FACE)?;
        face.decor.boxed = None;
        let revision = self.display_state.face_revision;
        let row = match &self.display_state.float_fit {
            Some((r, fit, row)) if *r == revision && *fit == face => *row,
            _ => {
                let row = self.face_row_height(vec![face.clone()], vec![FaceHandle(0)])?;
                self.display_state.float_fit = Some((revision, face, row));
                row
            }
        };
        Ok(if row == 0 { self.window_state.line } else { row } + room)
    }

    /// A floating header's pill, from LOOK's palette PALETTE in FT: on
    /// `romacs-pane-header-float`'s background (else the inactive tab's),
    /// outlined in `romacs-pane-header-float-border`'s foreground where
    /// that is defined.
    pub(super) fn float_pill(&self, palette: &mut BarFaces, ft: &super::super::FaceTable) -> Option<Pill> {
        let pill = palette.pill(self, ft, FLOAT_FACE, None).or_else(|| palette.pill(self, ft, "romacs-pane-header-tab-inactive", None))?;
        let border = palette.color(self, ft, FLOAT_BORDER_FACE).map(|(foreground, _)| foreground);
        Some(Pill { border, ..pill })
    }

    /// Where pixel X, Y of WINDOW, from its top left corner, falls in its
    /// floating pill, from the pill box's top left (`HeaderPlace::floating`: past
    /// its left fringe and margin): only on the pill it painted, as it
    /// painted it, its rounded corners' cutouts outside
    /// (`Rect::contains_rounded`, as the display hits it), while its pane
    /// still floats one (off the active pane). A click there is on the
    /// window's `tab-line`.
    pub(crate) fn float_pill_at(&mut self, window: Value, x: i64, y: i64) -> Result<Option<(i64, i64)>> {
        let id = self.window(window)?.id;
        let Some(record) = self.pane_headers.0.get(&id) else { return Ok(None) };
        let [body, _] = self.window_text_insets(window)?;
        let (dx, dy) = (x - i64::from(body + FLOAT_INSET_X), y - i64::from(FLOAT_INSET_Y));
        let inside = (0..i64::from(record.width)).contains(&dx) && (0..i64::from(record.height)).contains(&dy);
        if !inside || !record.state.look.is_some_and(HeaderLook::floating) { return Ok(None); }
        if self.window_header_placement(window)? != HeaderPlacement::FloatUnfocused { return Ok(None); }
        let top = self.top_frame(self.window(window)?.frame);
        if self.active_pane_window(top)?.0 == window { return Ok(None); }
        let Some(record) = self.pane_headers.0.remove(&id) else { return Ok(None) };
        let hit = if let Some((_, band)) = &record.painted
            && let Some(pill) = band.marks.segments.iter().find_map(|s| s.pill)
        {
            let point = Point::new(px::signed(dx), px::signed(dy));
            self.band_advances(&band.faces, FaceHandle(0), &band.text)
                .map(|advances| band.hits_pill(record.width, record.height, pill.radius, &advances, point))
        } else { Ok(false) };
        self.pane_headers.0.insert(id, record);
        Ok(hit?.then_some((dx, dy)))
    }
}

impl HeaderBand {
    /// Test the rounded outline of the visible part of the pill.
    fn hits_pill(&self, width: u32, height: u32, radius: u32, advances: &[f32], point: Point) -> bool {
        let places = self.marks.places(&self.text, px::of(width), HeaderShape::Float.pad(), advances);
        pill_span(&self.marks, &self.text.utf8, &places).is_some_and(|(start, end)| {
            Rect::new(start, 0.0, end - start, px::of(height)).contains_rounded(point, px::of(radius))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{FLOAT_SEGMENT, float_marks, float_name_limit, pill_span};
    use romacs_layout_input::{BandMarks, Pill, Segment};

    /// A floating header's segments become one pill over its whole text,
    /// each still named over it on no pill of its own.
    #[test]
    fn a_floating_header_is_one_pill_over_its_segments() {
        let pill = Pill { background: [1; 3], radius: 6, foreground: None, border: Some([9; 3]) };
        let mut marks = BandMarks { segments: vec![Segment { bytes: 0..3, name: "tab".into(), pill: Some(pill) },
            Segment { bytes: 3..5, name: "vc".into(), pill: None }], icons: vec![] };
        float_marks(&mut marks, 5, Some(pill));
        let shown: Vec<_> = marks.segments.iter().map(|s| (s.name.as_str(), s.bytes.clone(), s.pill.is_some())).collect();
        assert_eq!(shown, [(FLOAT_SEGMENT, 0..5, true), ("tab", 0..3, false), ("vc", 3..5, false)]);
    }

    #[test]
    fn the_pill_spans_its_visible_characters_only() {
        let pill = Pill { background: [0; 3], radius: 6, foreground: None, border: Some([9; 3]) };
        let marks = BandMarks { segments: vec![Segment { bytes: 1..4, name: "tab".into(), pill: Some(pill) }], icons: vec![] };
        let places = [Some((0.0, 10.0)), Some((10.0, 10.0)), Some((20.0, 10.0)), None, Some((40.0, 10.0))];
        assert_eq!(pill_span(&marks, "abcde", &places), Some((10.0, 30.0)));
        assert_eq!(pill_span(&BandMarks::default(), "abcde", &places), None);
    }

    #[test]
    fn a_floating_name_keeps_to_half_the_header_and_at_most_32_columns() {
        assert_eq!(float_name_limit(200), 32);
        assert_eq!(float_name_limit(40), 20);
        assert_eq!(float_name_limit(2), 4);
    }
}
