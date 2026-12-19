//! Pure text geometry the glyph pass draws by: where a glyph's origin
//! snaps to, and where its underline goes.

use romacs_display_protocol::px;
use romacs_display_protocol::types::Px;
use romacs_display_protocol::face::{UnderlineGeometry, UnderlinePosition, UnderlineStyle};

/// Snap a glyph origin's physical-pixel position to the nearest whole pixel,
/// matching GNU Emacs's whole-pixel glyph placement.
///
/// Every raster is drawn at a zero pen offset, so the atlas key carries no
/// position: a glyph rasterizes once however its origin falls, and the vertex
/// lands on the returned whole pixel, keeping bitmap and placement consistent.
pub(super) fn snap_glyph_origin(phys_x: f32, phys_y: f32) -> (i32, i32) {
    (snap(phys_x), snap(phys_y))
}

/// V's nearest whole pixel, a half rounding up: moved by whole pixels, it
/// moves by as many (`f32::round` takes a negative half away from zero,
/// so a row drawn from its own origin would snap apart from the frame).
fn snap(v: f32) -> i32 {
    px::position((v + 0.5).floor())
}

/// The underline of a run of underlined glyphs on one row (pgtkterm.c
/// `pgtk_draw_glyph_string`): a glyph that continues the glyph before it,
/// under the same descent-line rule and pixels above it, takes that
/// glyph's position and thickness, so the run keeps its first glyph's font
/// metrics (xdisp.c `font_for_underline_metrics`).  A wave is drawn apart:
/// it neither takes nor gives a run's line.  A run is one window's, as GNU
/// draws a window's underlines within its own glyph rows: a glyph of
/// another window beside it starts its own.
#[derive(Default)]
pub(super) struct UnderlineRun(Option<((i64, Px, f32), UnderlinePosition, UnderlineGeometry)>);

/// Where an underlined glyph is: its window, its x, its row's y, its width.
pub(super) type UnderlineCell = (i64, f32, f32, f32);

impl UnderlineRun {
    /// The geometry of the underline of a glyph in CELL (its window, x, row
    /// and width) placed by RULE, a WAVE or not, RESOLVE giving its own.
    pub(super) fn geometry(&mut self, cell: UnderlineCell, rule: UnderlinePosition,
                           wave: bool, resolve: impl FnOnce() -> UnderlineGeometry) -> UnderlineGeometry {
        use UnderlinePosition::{DescentLine, FontMetric};
        let (window, x, row, width) = cell;
        if wave {
            self.0 = None;
            return resolve();
        }
        let same_rule = |a, b| match (a, b) {
            (FontMetric { .. }, FontMetric { .. }) => true,
            (DescentLine { pixels_above: p }, DescentLine { pixels_above: q }) => p == q,
            _ => false,
        };
        let geometry = match self.0 {
            // The run's window, row and right end.
            Some(((in_window, at, end), before, geometry))
                if in_window == window && at == Px(row) && (end - x).abs() < 0.5 && same_rule(before, rule) => geometry,
            _ => resolve(),
        };
        self.0 = Some(((window, Px(row), x + width), rule, geometry));
        geometry
    }

    /// A glyph without an underline ends the run.
    pub(super) fn end(&mut self) { self.0 = None; }
}

/// Give PUSH each rect `(x, y, width, height)` an underline of STYLE draws
/// from X over WIDTH, its top and THICKNESS as given: a line, two
/// (pgtkterm.c: the second above the first by its thickness and a pixel),
/// a wave of 1 px steps, dots of its thickness 2 px apart, or 4 px dashes
/// 3 px apart.  None draws nothing.
pub(super) fn underline_segments(style: UnderlineStyle, (x, width): (f32, f32), (top_y, thickness): (f32, f32),
                                 mut push: impl FnMut(f32, f32, f32, f32)) {
    let end = x + width;
    let mut steps = |step: f32, dash: f32, lift: &dyn Fn(f32) -> f32| {
        let mut cx = x;
        while cx < end {
            push(cx, top_y + lift(cx), dash.min(end - cx), thickness);
            cx += step;
        }
    };
    match style {
        UnderlineStyle::Line => push(x, top_y, width, thickness),
        UnderlineStyle::Double => {
            push(x, top_y, width, thickness);
            push(x, top_y - thickness - 1.0, width, thickness);
        }
        UnderlineStyle::Wave => steps(1.0, 1.0, &|cx| ((cx - x) * std::f32::consts::TAU / 8.0).sin() * 2.0),
        UnderlineStyle::Dotted => steps(thickness + 2.0, thickness, &|_| 0.0),
        UnderlineStyle::Dashed => steps(7.0, 4.0, &|_| 0.0),
        UnderlineStyle::None => {}
    }
}

#[cfg(test)]
#[path = "text_geometry_tests.rs"]
mod tests;
