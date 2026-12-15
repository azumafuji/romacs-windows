use romacs_display_protocol::types::Px;
use super::{UnderlineRun, snap_glyph_origin, underline_segments};
use romacs_display_protocol::face::{UnderlineGeometry, UnderlinePosition, UnderlineStyle};

/// `snap_glyph_origin` places glyphs on whole pixels, so origins within one
/// pixel draw the same raster at the same place.
#[test]
fn snap_glyph_origin_is_position_invariant_and_pixel_snapped() {
    // Integer parts snap to the nearest whole pixel.
    assert_eq!(snap_glyph_origin(10.4, 20.6).0, 10);
    assert_eq!(snap_glyph_origin(10.4, 20.6).1, 21);
    assert_eq!(snap_glyph_origin(10.6, 20.4).0, 11);

    // Position-invariance: two origins in the same pixel snap alike.
    assert_eq!(
        snap_glyph_origin(30.05, 40.05),
        snap_glyph_origin(30.45, 40.45)
    );
    // ...and so does a fractional scroll drift that stays within a pixel.
    assert_eq!(
        snap_glyph_origin(100.0, 200.1),
        snap_glyph_origin(100.0, 200.3)
    );
}

/// pgtkterm.c: a run of underlined glyphs keeps its first glyph's
/// underline while the faces share a placement rule; `:position 3' after
/// `:position t', a gap or another row places the line again.
#[test]
fn an_underlined_run_keeps_its_first_glyph_s_underline() {
    let metric = |offset| UnderlinePosition::FontMetric { offset_from_baseline: offset };
    let geometry = |top_y| UnderlineGeometry { top_y, thickness: 1.0 };
    let mut run = UnderlineRun::default();
    assert_eq!(run.geometry((1, 0.0, 10.0, 8.0), metric(1), false, || geometry(20.0)), geometry(20.0));
    // Another font's metric rule, continuing: the run's line.
    assert_eq!(run.geometry((1, 8.0, 10.0, 8.0), metric(3), false, || geometry(24.0)), geometry(20.0));
    // A descent-line rule: its own.
    let at_descent = |pixels_above| UnderlinePosition::DescentLine { pixels_above };
    assert_eq!(run.geometry((1, 16.0, 10.0, 8.0), at_descent(0), false, || geometry(26.0)), geometry(26.0));
    assert_eq!(run.geometry((1, 24.0, 10.0, 8.0), at_descent(3), false, || geometry(23.0)), geometry(23.0));
    // A gap, then another row.
    assert_eq!(run.geometry((1, 40.0, 10.0, 8.0), at_descent(3), false, || geometry(22.0)), geometry(22.0));
    assert_eq!(run.geometry((1, 48.0, 40.0, 8.0), at_descent(3), false, || geometry(52.0)), geometry(52.0));
    run.end();
    assert_eq!(run.geometry((1, 56.0, 40.0, 8.0), at_descent(3), false, || geometry(50.0)), geometry(50.0));
    // A wave after a line keeps its own, and the line after it its own.
    assert_eq!(run.geometry((1, 64.0, 40.0, 8.0), at_descent(3), true, || geometry(47.0)), geometry(47.0));
    assert_eq!(run.geometry((1, 72.0, 40.0, 8.0), at_descent(3), false, || geometry(51.0)), geometry(51.0));
    // Another window's glyph beside it, under the same rule: its own.
    assert_eq!(run.geometry((2, 80.0, 40.0, 8.0), at_descent(3), false, || geometry(49.0)), geometry(49.0));
}

fn segments(style: UnderlineStyle, width: f32) -> Vec<(f32, f32, f32, f32)> {
    let mut out = Vec::new();
    underline_segments(style, (10.0, width), (20.0, 1.0), |x, y, w, h| out.push((x, y, w, h)));
    out
}

/// pgtkterm.c: the second line of a double underline goes above the first,
/// by its thickness and a pixel; dots and dashes stop at the glyph's edge.
#[test]
fn underline_styles_draw_their_segments_within_the_glyph() {
    assert_eq!(segments(UnderlineStyle::Line, 8.0), [(10.0, 20.0, 8.0, 1.0)]);
    assert_eq!(segments(UnderlineStyle::Double, 8.0), [(10.0, 20.0, 8.0, 1.0), (10.0, 18.0, 8.0, 1.0)]);
    assert_eq!(segments(UnderlineStyle::Dotted, 7.0), [(10.0, 20.0, 1.0, 1.0), (13.0, 20.0, 1.0, 1.0), (16.0, 20.0, 1.0, 1.0)]);
    assert_eq!(segments(UnderlineStyle::Dashed, 9.0), [(10.0, 20.0, 4.0, 1.0), (17.0, 20.0, 2.0, 1.0)]);
    let wave = segments(UnderlineStyle::Wave, 8.0);
    assert_eq!(wave.len(), 8);
    assert!(wave.iter().all(|&(_, y, w, _)| (18.0..=22.0).contains(&y) && Px(w) == Px(1.0)), "{wave:?}");
    assert!(segments(UnderlineStyle::None, 8.0).is_empty());
}
