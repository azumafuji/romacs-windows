//! GNU's spacing rules for tabs and display stretches.
use crate::StretchWidth;
use romacs_display_protocol::px;

/// The stretch a TAB at X takes on a window-system frame (GNU xdisp.c
/// `gui_produce_glyphs`): to the next multiple of `TAB_WIDTH` spaces of the
/// tab's face, or to the one after when that is less than a space away. X
/// counts from the start of the line, in pixels.
#[must_use]
pub fn tab_advance(x: f64, space: f64, tab_width: u32) -> f64 {
    let tab = f64::from(tab_width) * space;
    if tab <= 0.0 {
        return 0.0;
    }
    let mut next = ((x + tab) / tab).floor() * tab;
    if next - x < space {
        next += tab;
    }
    next - x
}

/// The pixels a stretch of WIDTH at X on its row takes (GNU xdisp.c
/// `produce_stretch_glyph` on a window-system frame), `LINE_X` being X
/// counted from the start of the line, as `:align-to` measures. A width
/// that is not positive is one pixel unless `ZERO_OK`; on a row that
/// continues (`LAST_VISIBLE_X` given), a stretch that would pass its last
/// visible x ends a pixel before it, so it never continues the row. The
/// answer is a single glyph's when positive, and none otherwise.
#[must_use]
pub fn stretch_advance(
    width: StretchWidth,
    x: f64,
    line_x: f64,
    last_visible_x: Option<f64>,
) -> f64 {
    let (mut width, zero_ok) = match width {
        StretchWidth::Width { width, zero_ok } => (px::signed64(width), zero_ok),
        StretchWidth::AlignTo(target) => ((px::signed64(target) - line_x).max(0.0), true),
    };
    if width <= 0.0 && (width < 0.0 || !zero_ok) {
        width = 1.0;
    }
    if let Some(last) = last_visible_x
        && width > 0.0
        && x + width > last
    {
        width = last - x - 1.0;
    }
    width
}

#[cfg(test)]
mod tests {
    use super::{StretchWidth, stretch_advance, tab_advance};

    /// GNU's stops: the next multiple of `TAB_WIDTH` spaces, or the one
    /// after when that is less than a space away.
    #[test]
    fn tab_advance_reaches_the_next_stop_a_space_or_more_away() {
        for (x, space, columns, expected) in [
            (0.0, 10.0, 8, 80.0_f64),
            (10.0, 10.0, 8, 70.0),
            (79.0, 10.0, 8, 81.0),
            (70.0, 10.0, 8, 10.0),
            (80.0, 10.0, 8, 80.0),
            (3.0, 7.0, 1, 11.0),
        ] {
            let actual = tab_advance(x, space, columns);
            assert_eq!(
                actual.to_bits(),
                expected.to_bits(),
                "tab at {x} advanced {actual}, expected {expected}"
            );
        }
    }

    /// GNU's stretch widths: `:width' as given, at least a pixel unless
    /// zero is allowed; `:align-to' to its target from the line's start,
    /// never negative; on a continued row, a pixel short of the last
    /// visible x.
    #[test]
    fn stretch_advance_is_produce_stretch_glyphs() {
        let width = |width, zero_ok| StretchWidth::Width { width, zero_ok };
        for (stretch, x, line_x, last, expected) in [
            (width(20, true), 10.0, 10.0, None, 20.0_f64),
            (
                StretchWidth::AlignTo(16_777_217),
                0.0,
                16_777_216.0,
                None,
                1.0,
            ),
            (width(0, true), 10.0, 10.0, None, 0.0),
            (width(0, false), 10.0, 10.0, None, 1.0),
            (width(-3, true), 10.0, 10.0, None, 1.0),
            (StretchWidth::AlignTo(50), 10.0, 30.0, None, 20.0),
            (StretchWidth::AlignTo(20), 10.0, 30.0, None, 0.0),
            (width(500, true), 10.0, 10.0, Some(100.0), 89.0),
            (width(500, true), 10.0, 10.0, None, 500.0),
            (StretchWidth::AlignTo(500), 0.0, 0.0, Some(100.0), 99.0),
        ] {
            let actual = stretch_advance(stretch, x, line_x, last);
            assert_eq!(
                actual.to_bits(),
                expected.to_bits(),
                "{stretch:?} at {x} advanced {actual}, expected {expected}"
            );
        }
    }
}
