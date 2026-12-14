//! Procedural glyphs as rasterized and cached for a layout cell.

use super::{install_fonts, test_resolved_font, try_test_atlas, try_test_device_and_atlas};
use crate::glyph_atlas::{GlyphKey, GlyphPixelKind, SubpixelRequest};
use romacs_display_protocol::face::{BoxLineWidth, BoxType, Face};
use romacs_display_protocol::font::{
    CharFontTable, FontAdvancePx, ResolvedCharGlyph, ResolvedFont, ResolvedFontAdvance, ResolvedFontId,
    ResolvedFontTable, ResolvedGlyphId, ShapedClusterTable,
};
use romacs_display_protocol::types::FaceId;
use romacs_display_protocol::{BoxVerticalEdges, FrameFaceMap};

fn cell_font(id: ResolvedFontId, name: &str, width: f32) -> ResolvedFont {
    test_resolved_font(
        id,
        name,
        14.0,
        width,
        ResolvedFontAdvance::MonospaceCells(FontAdvancePx::new(width).unwrap()),
    )
}

fn cell_face(id: FaceId, font: ResolvedFontId) -> Face {
    let mut face = Face::new(id);
    face.font_size = 16.0;
    face.font_ascent = 14;
    face.font_descent = 5;
    face.default_resolved_font_id = Some(font);
    face
}

#[test]
fn geometric_sprites_rasterize_pixel_exact_cell_bitmaps_for_monospace_faces() {
    let Some(mut atlas) = try_test_atlas() else {
        return;
    };
    let mono_id = ResolvedFontId(701);
    let prop_id = ResolvedFontId(702);
    install_fonts(
        &mut atlas,
        [
            cell_font(mono_id, "M PLUS 1 Code", 9.0),
            test_resolved_font(
                prop_id,
                "Proportional Fixture",
                14.0,
                9.0,
                ResolvedFontAdvance::PerGlyph,
            ),
        ],
    );
    let mono_face = cell_face(FaceId::new(31), mono_id);

    for ch in ['─', '╭', '█', '⣿', '\u{E0B0}'] {
        let res = atlas
            .try_rasterize_geometric_char(ch, Some(&mono_face), None)
            .unwrap_or_else(|| panic!("expected procedural sprite for U+{:04X}", ch as u32));
        assert_eq!((res.width, res.height), (9, 19));
        assert_eq!(res.bearing_x.to_bits(), 0.0_f32.to_bits());
        assert_eq!(res.bearing_y.to_bits(), 14.0_f32.to_bits());
        assert_eq!(res.advance_width.to_bits(), 9.0_f32.to_bits());
        assert_eq!(res.pixel_kind, GlyphPixelKind::AlphaMask);
        assert_eq!(res.pixel_data.len(), 9 * 19);
    }

    // HiDPI 2x scale doubles physical dimensions and bearings cleanly.
    atlas.set_scale_factor(2.0);
    let hi = atlas
        .try_rasterize_geometric_char('┌', Some(&mono_face), None)
        .expect("2x procedural box corner");
    assert_eq!((hi.width, hi.height), (18, 38));
    assert_eq!(hi.bearing_x.to_bits(), 0.0_f32.to_bits());
    assert_eq!(hi.bearing_y.to_bits(), 28.0_f32.to_bits());
    assert_eq!(hi.advance_width.to_bits(), 18.0_f32.to_bits());

    // Proportional fonts (PerGlyph) and degenerate metrics fall back safely.
    let mut prop_face = mono_face.clone();
    prop_face.default_resolved_font_id = Some(prop_id);
    assert!(
        atlas
            .try_rasterize_geometric_char('─', Some(&prop_face), None)
            .is_none()
    );

    let mut zero_metrics_face = mono_face.clone();
    zero_metrics_face.font_ascent = 0;
    zero_metrics_face.font_descent = 0;
    assert!(
        atlas
            .try_rasterize_geometric_char('─', Some(&zero_metrics_face), None)
            .is_none()
    );
    assert!(
        atlas
            .try_rasterize_geometric_char('A', Some(&mono_face), None)
            .is_none()
    );
}

#[test]
fn geometric_sprites_use_layout_cell_box_and_distinct_cache_keys_for_fallback_rows_and_powerline() {
    let Some((device, queue, mut atlas)) = try_test_device_and_atlas() else {
        return;
    };
    let mono_id = ResolvedFontId(711);
    let icon_id = ResolvedFontId(712);
    let mut fonts = ResolvedFontTable::default();
    fonts.insert(mono_id, cell_font(mono_id, "Adwaita Mono Fixture", 10.0));
    fonts.insert(
        icon_id,
        test_resolved_font(
            icon_id,
            "Icon Fallback Fixture",
            16.0,
            8.0,
            ResolvedFontAdvance::PerGlyph,
        ),
    );
    let face_id = FaceId::new(32);
    let mut char_fonts = CharFontTable::default();
    char_fonts.entry(face_id).or_default().insert(
        '\u{E0B2}',
        ResolvedCharGlyph {
            resolved_font_id: icon_id,
            glyph_id: ResolvedGlyphId::new(42),
            advance_px: 8.0,
        },
    );
    atlas.install_frame_fonts(
        &FrameFaceMap::default(),
        &fonts,
        &char_fonts,
        &ShapedClusterTable::default(),
    );

    let face = cell_face(face_id, mono_id);
    let key = |ch, height, ascent| {
        GlyphKey::for_cell(
            ch,
            face_id,
            face.font_size.to_bits(),
            (Some(&face), BoxVerticalEdges::default()),
            (10.0, height, ascent, 1.0),
        )
    };
    // The fallback row is taller than the face's own line.
    let short = key('│', 19.0, 14.0);
    let tall = key('│', 21.0, 16.0);
    assert_ne!(short.identity(0), tall.identity(0));
    for (glyph, height, bearing) in [(&short, 19, 14.0_f32), (&tall, 21, 16.0)] {
        let handle = atlas
            .get_or_create_atlas(&device, &queue, glyph, Some(&face), SubpixelRequest::Disabled)
            .expect("procedural vertical bar");
        let entry = handle.entry;
        assert_eq!((entry.rect().width(), entry.rect().height()), (10, height));
        assert_eq!(entry.metrics().bearing_y.to_bits(), bearing.to_bits());
    }
    assert_eq!(
        atlas.len(),
        2,
        "distinct row heights must not collide in the atlas cache"
    );

    // Powerline gets the 10px host column despite the 8px fallback advance.
    let powerline = key('\u{E0B2}', 21.0, 16.0);
    let pl = atlas
        .get_or_create_atlas(
            &device,
            &queue,
            &powerline,
            Some(&face),
            SubpixelRequest::Disabled,
        )
        .expect("procedural Powerline left triangle");
    assert_eq!((pl.entry.rect().width(), pl.entry.rect().height()), (10, 21));
    assert_eq!(pl.advance_width.to_bits(), 10.0_f32.to_bits());
    assert_eq!(pl.entry.metrics().bearing_y.to_bits(), 16.0_f32.to_bits());
}

#[test]
fn boxed_face_trailing_geometric_glyph_stays_inside_right_and_horizontal_borders() {
    let Some((device, queue, mut atlas)) = try_test_device_and_atlas() else {
        return;
    };
    let mono_id = ResolvedFontId(721);
    install_fonts(&mut atlas, [cell_font(mono_id, "Adwaita Mono Boxed", 10.0)]);
    let face_id = FaceId::new(33);
    let mut boxed_face = cell_face(face_id, mono_id);
    boxed_face.box_type = BoxType::Line;
    boxed_face.box_line_width = BoxLineWidth::from_gnu(2);
    boxed_face.box_vertical_line_width = Some(BoxLineWidth::from_gnu(2));

    // Layout adds 2px right-border trail to the trailing glyph (width = 10 + 2 = 12)
    // and 2px top/bottom padding to the row (height = 19 + 4 = 23, ascent = 14 + 2 = 16).
    let trailing_key = GlyphKey::for_cell(
        '█',
        face_id,
        16.0_f32.to_bits(),
        (Some(&boxed_face), BoxVerticalEdges::Right),
        (12.0, 23.0, 16.0, 1.0),
    );
    let trailing = atlas
        .get_or_create_atlas(
            &device,
            &queue,
            &trailing_key,
            Some(&boxed_face),
            SubpixelRequest::Disabled,
        )
        .expect("boxed trailing full block");
    assert_eq!(
        (trailing.entry.rect().width(), trailing.entry.rect().height()),
        (10, 19)
    );
    assert_eq!(trailing.entry.metrics().bearing_x.to_bits(), 0.0_f32.to_bits());
    assert_eq!(trailing.entry.metrics().bearing_y.to_bits(), 14.0_f32.to_bits());

    // An inside-box single glyph owning both left and right edges insets both sides.
    let inside_both_key = GlyphKey::for_cell(
        '█',
        face_id,
        16.0_f32.to_bits(),
        (Some(&boxed_face), BoxVerticalEdges::Both),
        (10.0, 19.0, 14.0, 1.0),
    );
    assert_ne!(trailing_key.identity(0), inside_both_key.identity(0));
    let inside = atlas
        .get_or_create_atlas(
            &device,
            &queue,
            &inside_both_key,
            Some(&boxed_face),
            SubpixelRequest::Disabled,
        )
        .expect("inside-boxed full block");
    assert_eq!(
        (inside.entry.rect().width(), inside.entry.rect().height()),
        (6, 15)
    );
    assert_eq!(inside.entry.metrics().bearing_x.to_bits(), 2.0_f32.to_bits());
    assert_eq!(inside.entry.metrics().bearing_y.to_bits(), 12.0_f32.to_bits());
}
